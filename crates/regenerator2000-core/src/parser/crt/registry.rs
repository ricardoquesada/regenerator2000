//! Official VICE `.crt` hardware registry (`0..=87`), boot modes, and `subtype` naming.

use crate::parser::crt::format::CrtMachine;

/// Hardware boot configuration mode (`EXROM`/`GAME` lines) at C64 reset.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum C64CartBootMode {
    /// Determined by `.crt` header `EXROM`/`GAME` lines and `CHIP` addresses (ID `0`).
    GenericFromHeader,
    /// `8 KiB` Game (`EXROM=0, GAME=1`): `ROML` at `$8000-$9FFF`.
    Game8K,
    /// `16 KiB` Game (`EXROM=0, GAME=0`): `ROML` at `$8000-$9FFF`, `ROMH` at `$A000-$BFFF`.
    Game16K,
    /// Ultimax (`EXROM=1, GAME=0`): `ROMH` at `$E000-$FFFF`, optional `ROML` at `$8000-$9FFF`.
    Ultimax,
    /// Cartridge disabled or passthrough at boot (e.g., `Capture`, `Magic Voice`, `RAMLink`).
    DisabledOrPassthrough,
}

/// Describes how a `.crt` cartridge's `CHIP` packets map into 6502 memory views.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootLayout {
    /// Generic ID `0`: handles `2 KiB`/`4 KiB`/`8 KiB`/`12 KiB`/`16 KiB` normal and Ultimax.
    Generic,
    /// Banked `8 KiB` `ROML` (`$8000-$9FFF`); `boot_bank` is typically `0` (or `1` for `AR2`/`AR3`/`AR4`).
    SingleWindow8K {
        /// Bank index active at power-on / reset.
        boot_bank: u16,
    },
    /// Banked `16 KiB` (`$8000-$BFFF`), including split `$8000`+`$A000` `CHIP`s.
    SingleWindow16K {
        /// Bank index active at power-on / reset.
        boot_bank: u16,
    },
    /// Direct Ultimax `ROMH` mapped at `$E000-$FFFF` (e.g., `EXOS`, `Formel 64`, `Snapshot 64`).
    UltimaxRomH {
        /// Bank index active at power-on / reset.
        boot_bank: u16,
    },
    /// `16 KiB` (`$8000` `ROML` + `$A000` `ROMH`, or `16 KiB` `CHIP` at `$8000`) where `boot_bank` `ROMH` maps to `$E000-$FFFF`.
    UltimaxRemappedRomH {
        /// Bank index whose `ROMH` maps to `$E000-$FFFF` at power-on / reset.
        boot_bank: u16,
    },
    /// Every bank maps `ROML` (`$8000-$9FFF`) + `ROMH` (`$E000-$FFFF`) in Ultimax mode (`MultiMAX`).
    UltimaxDualWindowAllBanks {
        /// Bank index active at power-on / reset.
        boot_bank: u16,
    },
    /// `Final Cartridge Plus` (ID `29`): `32 KiB` `CHIP` at `$0000`, `EPROM` `$2000..$4000` -> `$E000`, `$4000..$8000` -> `$8000`.
    FinalCartridgePlus,
    /// `Zaxxon` (ID `18`): `4 KiB` `ROML` at `$8000` (mirrored `$9000`) + Bank `0`/`1` `8 KiB` `ROMH` at `$A000`.
    Zaxxon,
    /// `Fun Play` / `Power Play` (ID `7`): `CHIP.bank` stores raw `$DE00` register bits.
    FunPlay,
    /// `Ocean` Type 1 (ID `5`): `<=128 KiB` mirrors `8 KiB` across `$8000-$BFFF`; `256 KiB` splits `$8000`/`$A000`; `512 KiB` uses `8 KiB` banks.
    Ocean,
}

/// Metadata entry for a single VICE C64 `.crt` hardware ID.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrtHardwareSpec {
    /// Official VICE `.crt` hardware ID (`0..=87`).
    pub id: u16,
    /// Canonical VICE cartridge hardware name.
    pub name: &'static str,
    /// Hardware boot mode at C64 power-on / reset.
    pub boot_mode: C64CartBootMode,
    /// Memory mapping layout archetype.
    pub layout: BootLayout,
}

/// Helper constructor for concise, verified entries in [`C64_HARDWARE_SPECS`].
const fn spec(
    id: u16,
    name: &'static str,
    boot_mode: C64CartBootMode,
    layout: BootLayout,
) -> CrtHardwareSpec {
    CrtHardwareSpec {
        id,
        name,
        boot_mode,
        layout,
    }
}

/// Complete declarative table of all 88 official VICE C64 `.crt` hardware IDs (`0..=87`).
///
/// Verified directly against VICE `src/cartridge.h`, `src/tools/cartconv/c64-cartridges.c`,
/// and `src/c64/cart/*.c`.
pub const C64_HARDWARE_SPECS: [CrtHardwareSpec; 88] = [
    spec(
        0,
        "Generic C64 Cartridge",
        C64CartBootMode::GenericFromHeader,
        BootLayout::Generic,
    ),
    spec(
        1,
        "Action Replay V5",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        2,
        "KCS Power Cartridge",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        3,
        "The Final Cartridge III",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        4,
        "Simons' BASIC",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(5, "Ocean", C64CartBootMode::Game16K, BootLayout::Ocean),
    spec(
        6,
        "Expert Cartridge",
        C64CartBootMode::DisabledOrPassthrough,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(7, "Fun Play", C64CartBootMode::Game8K, BootLayout::FunPlay),
    spec(
        8,
        "Super Games",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        9,
        "Atomic Power",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        10,
        "Epyx FastLoad",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        11,
        "Westermann Learning",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        12,
        "REX Utility",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        13,
        "The Final Cartridge",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        14,
        "Magic Formel",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        15,
        "C64 Games System",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        16,
        "Warp Speed",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        17,
        "Dinamic",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(18, "Zaxxon", C64CartBootMode::Game16K, BootLayout::Zaxxon),
    spec(
        19,
        "Magic Desk",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        20,
        "Super Snapshot V5",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRemappedRomH { boot_bank: 0 },
    ),
    spec(
        21,
        "Comal 80",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        22,
        "Structured BASIC",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        23,
        "ROSS",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        24,
        "Dela EP64",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        25,
        "Dela EP7x8",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        26,
        "Dela EP256",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        27,
        "REX 256K EPROM Cart",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        28,
        "Mikro Assembler",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        29,
        "Final Cartridge Plus",
        C64CartBootMode::Ultimax,
        BootLayout::FinalCartridgePlus,
    ),
    spec(
        30,
        "Action Replay MK4",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 1 },
    ),
    spec(
        31,
        "Stardos",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        32,
        "EasyFlash",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRemappedRomH { boot_bank: 0 },
    ),
    spec(
        33,
        "EasyFlash Xbank",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        34,
        "Capture",
        C64CartBootMode::DisabledOrPassthrough,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        35,
        "Action Replay MK3",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 1 },
    ),
    spec(
        36,
        "Retro Replay",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        37,
        "MMC64",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        38,
        "MMC Replay",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        39,
        "IDE64",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        40,
        "Super Snapshot V4",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 1 },
    ),
    spec(
        41,
        "IEEE-488 Interface",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        42,
        "Game Killer",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        43,
        "Prophet64",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        44,
        "EXOS",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        45,
        "Freeze Frame",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        46,
        "Freeze Machine",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        47,
        "Snapshot 64",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        48,
        "Super Explode V5.0",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        49,
        "Magic Voice",
        C64CartBootMode::DisabledOrPassthrough,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        50,
        "Action Replay MK2",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 1 },
    ),
    spec(
        51,
        "MACH 5",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        52,
        "Diashow-Maker",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        53,
        "Pagefox",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        54,
        "Kingsoft",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        55,
        "Silverrock 128KiB Cartridge",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        56,
        "Formel 64",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 2 },
    ),
    spec(
        57,
        "RGCD",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        58,
        "RR-Net MK3",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        59,
        "Easy Calc Result",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        60,
        "GMod2",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        61,
        "MAX Basic",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        62,
        "GMod3",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        63,
        "ZIPP-CODE 48",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        64,
        "Blackbox V8",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        65,
        "Blackbox V3",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        66,
        "Blackbox V4",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        67,
        "REX RAM-Floppy",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        68,
        "BIS-Plus",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        69,
        "SD-BOX",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        70,
        "MultiMAX",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxDualWindowAllBanks { boot_bank: 0 },
    ),
    spec(
        71,
        "Blackbox V9",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRemappedRomH { boot_bank: 1 },
    ),
    spec(
        72,
        "Lt. Kernal Host Adaptor",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        73,
        "RAMLink",
        C64CartBootMode::DisabledOrPassthrough,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        74,
        "Drean",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        75,
        "IEEE Flash! 64",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        76,
        "HES Turtle Graphics II",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        77,
        "Freeze Frame MK2",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        78,
        "Partner 64",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        79,
        "Hyper-BASIC",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 3 },
    ),
    spec(
        80,
        "Universal Cartridge 1",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        81,
        "Universal Cartridge 1.5",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        82,
        "Universal Cartridge 2",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        83,
        "BMP Data Turbo 2000",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        84,
        "Profi-DOS",
        C64CartBootMode::Ultimax,
        BootLayout::UltimaxRomH { boot_bank: 0 },
    ),
    spec(
        85,
        "Magic Desk 16K",
        C64CartBootMode::Game16K,
        BootLayout::SingleWindow16K { boot_bank: 0 },
    ),
    spec(
        86,
        "PTV Megabyter",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
    spec(
        87,
        "Magic Desk Plus",
        C64CartBootMode::Game8K,
        BootLayout::SingleWindow8K { boot_bank: 0 },
    ),
];

/// Looks up the C64 hardware specification for a VICE `.crt` `hardware_type` ID (`0..=87`).
///
/// Returns `None` when `hardware_type` is outside `0..=87`.
#[must_use]
pub fn hardware_spec(hardware_type: u16) -> Option<&'static CrtHardwareSpec> {
    C64_HARDWARE_SPECS.get(usize::from(hardware_type))
}

/// Returns the human-readable hardware name for `(machine, hardware_type, subtype)`.
///
/// For [`CrtMachine::C64`], resolves CRT v1.1+ `subtype` names for `Comal 80` (`21`),
/// `Retro Replay` / `Nordic Replay` (`36`), `RGCD` / `RGCD (Hucky)` (`57`), and
/// `Magic Desk Plus` (`87`), falling back to the base name for unknown subtypes.
#[must_use]
pub fn hardware_name(machine: CrtMachine, hardware_type: u16, subtype: u8) -> String {
    match machine {
        CrtMachine::C64 => c64_hardware_name(hardware_type, subtype),
        CrtMachine::C128 => c128_hardware_name(hardware_type),
        CrtMachine::Vic20 => vic20_hardware_name(hardware_type),
        CrtMachine::Plus4 => plus4_hardware_name(hardware_type),
        CrtMachine::Cbm2 => cbm2_hardware_name(hardware_type),
    }
}

/// Resolves a C64 cartridge hardware name including CRT v1.1+ `subtype` variants.
#[must_use]
fn c64_hardware_name(hardware_type: u16, subtype: u8) -> String {
    match (hardware_type, subtype) {
        (21, 1) => "Comal 80 (Grey)".to_string(),
        (36, 1) => "Nordic Replay".to_string(),
        (57, 1) => "RGCD (Hucky)".to_string(),
        (87, 1) => "Magic Desk Plus (SRAM + 8K EEPROM)".to_string(),
        (87, 2) => "Magic Desk Plus (32K EEPROM)".to_string(),
        (87, 3) => "Magic Desk Plus (8K EEPROM)".to_string(),
        (87, 4) => "Magic Desk Plus (SRAM)".to_string(),
        _ => hardware_spec(hardware_type).map_or_else(
            || format!("Unknown Type ({hardware_type})"),
            |s| s.name.to_string(),
        ),
    }
}

/// Resolves a C128 cartridge hardware name from VICE `cartridge.h`.
#[must_use]
fn c128_hardware_name(hardware_type: u16) -> String {
    match hardware_type {
        0 => "Generic Function ROM".to_string(),
        1 => "Warp Speed 128".to_string(),
        2 => "Partner 128".to_string(),
        3 => "Comal 80 (C128)".to_string(),
        4 => "Magic Desk 128".to_string(),
        5 => "Gmod2-C128".to_string(),
        _ => format!("Unknown Type ({hardware_type})"),
    }
}

/// Resolves a VIC-20 cartridge hardware name from VICE `cartridge.h`.
#[must_use]
fn vic20_hardware_name(hardware_type: u16) -> String {
    match hardware_type {
        0 => "Generic Cartridge ROM".to_string(),
        1 => "Mega-Cart".to_string(),
        2 => "Behr Bonz".to_string(),
        3 => "Vic Flash Plugin".to_string(),
        4 => "UltiMem".to_string(),
        5 => "Final Expansion".to_string(),
        6 => "Rabbit Tape".to_string(),
        7 => "Super Expander".to_string(),
        8 => "Mikro Assembler".to_string(),
        9 => "Write Now".to_string(),
        10 => "Minimon".to_string(),
        _ => format!("Unknown Type ({hardware_type})"),
    }
}

/// Resolves a Plus/4 cartridge hardware name from VICE `cartridge.h`.
#[must_use]
fn plus4_hardware_name(hardware_type: u16) -> String {
    match hardware_type {
        0 => "Generic Cartridge ROM".to_string(),
        1 => "c264 Magic Cart".to_string(),
        2 => "Plus4 Multi Cart".to_string(),
        3 => "1MB Cartridge".to_string(),
        4 => "Speedy".to_string(),
        _ => format!("Unknown Type ({hardware_type})"),
    }
}

/// Resolves a CBM-II cartridge hardware name from VICE `cartridge.h`.
#[must_use]
fn cbm2_hardware_name(hardware_type: u16) -> String {
    match hardware_type {
        0 => "Generic Cartridge ROM".to_string(),
        _ => format!("Unknown Type ({hardware_type})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_covers_all_88_vice_ids_contiguous() {
        assert_eq!(C64_HARDWARE_SPECS.len(), 88);
        for (idx, spec) in C64_HARDWARE_SPECS.iter().enumerate() {
            assert_eq!(
                usize::from(spec.id),
                idx,
                "C64_HARDWARE_SPECS index {idx} has mismatched id {}",
                spec.id
            );
            assert!(
                !spec.name.is_empty(),
                "C64_HARDWARE_SPECS id {idx} must have non-empty name"
            );
            assert_eq!(
                hardware_spec(spec.id),
                Some(spec),
                "hardware_spec({}) lookup mismatch",
                spec.id
            );
        }

        assert_eq!(hardware_spec(88), None, "ID 88 is outside 0..=87");
        assert_eq!(hardware_spec(u16::MAX), None, "u16::MAX is outside 0..=87");
    }

    #[test]
    fn registry_fixes_seven_previously_wrong_ids() {
        let expected = [
            (7u16, "Fun Play"),
            (12, "REX Utility"),
            (13, "The Final Cartridge"),
            (17, "Dinamic"),
            (18, "Zaxxon"),
            (33, "EasyFlash Xbank"),
            (43, "Prophet64"),
            (36, "Retro Replay"),
        ];

        for (id, name) in expected {
            assert_eq!(
                hardware_name(CrtMachine::C64, id, 0),
                name,
                "wrong hardware name for ID {id}"
            );
        }
    }

    #[test]
    fn registry_subtype_names_for_v11_headers() {
        assert_eq!(hardware_name(CrtMachine::C64, 36, 0), "Retro Replay");
        assert_eq!(hardware_name(CrtMachine::C64, 36, 1), "Nordic Replay");
        assert_eq!(hardware_name(CrtMachine::C64, 36, 99), "Retro Replay");

        assert_eq!(hardware_name(CrtMachine::C64, 57, 0), "RGCD");
        assert_eq!(hardware_name(CrtMachine::C64, 57, 1), "RGCD (Hucky)");
        assert_eq!(hardware_name(CrtMachine::C64, 57, 42), "RGCD");

        assert_eq!(hardware_name(CrtMachine::C64, 21, 0), "Comal 80");
        assert_eq!(hardware_name(CrtMachine::C64, 21, 1), "Comal 80 (Grey)");
        assert_eq!(hardware_name(CrtMachine::C64, 21, 5), "Comal 80");

        assert_eq!(hardware_name(CrtMachine::C64, 87, 0), "Magic Desk Plus");
        assert_eq!(
            hardware_name(CrtMachine::C64, 87, 1),
            "Magic Desk Plus (SRAM + 8K EEPROM)"
        );
        assert_eq!(
            hardware_name(CrtMachine::C64, 87, 2),
            "Magic Desk Plus (32K EEPROM)"
        );
        assert_eq!(
            hardware_name(CrtMachine::C64, 87, 3),
            "Magic Desk Plus (8K EEPROM)"
        );
        assert_eq!(
            hardware_name(CrtMachine::C64, 87, 4),
            "Magic Desk Plus (SRAM)"
        );
        assert_eq!(hardware_name(CrtMachine::C64, 87, 99), "Magic Desk Plus");
    }

    #[test]
    fn registry_boot_banks_and_passthrough_flags() {
        for id in [30u16, 35, 50] {
            let spec = hardware_spec(id).expect("AR2/3/4 spec must exist");
            assert_eq!(
                spec.layout,
                BootLayout::SingleWindow8K { boot_bank: 1 },
                "ID {id} must boot on Bank 1"
            );
        }

        assert_eq!(
            hardware_spec(40).expect("SS4 spec").layout,
            BootLayout::SingleWindow16K { boot_bank: 1 }
        );
        assert_eq!(
            hardware_spec(56).expect("Formel 64 spec").layout,
            BootLayout::UltimaxRomH { boot_bank: 2 }
        );
        assert_eq!(
            hardware_spec(71).expect("Blackbox V9 spec").layout,
            BootLayout::UltimaxRemappedRomH { boot_bank: 1 }
        );
        for id in [20u16, 32] {
            assert_eq!(
                hardware_spec(id).expect("EF/SS5 spec").layout,
                BootLayout::UltimaxRemappedRomH { boot_bank: 0 },
                "ID {id} must use UltimaxRemappedRomH boot_bank=0"
            );
        }
        assert_eq!(
            hardware_spec(70).expect("MultiMAX spec").layout,
            BootLayout::UltimaxDualWindowAllBanks { boot_bank: 0 }
        );
        assert_eq!(
            hardware_spec(29).expect("FC+ spec").layout,
            BootLayout::FinalCartridgePlus
        );
        for id in [34u16, 49] {
            assert_eq!(
                hardware_spec(id)
                    .expect("Capture/Magic Voice spec")
                    .boot_mode,
                C64CartBootMode::DisabledOrPassthrough,
                "ID {id} must be DisabledOrPassthrough"
            );
        }
        for id in [78u16, 84] {
            assert_eq!(
                hardware_spec(id)
                    .expect("Partner 64/Profi-DOS spec")
                    .boot_mode,
                C64CartBootMode::Ultimax,
                "ID {id} must use Ultimax boot_mode"
            );
        }
    }
}
