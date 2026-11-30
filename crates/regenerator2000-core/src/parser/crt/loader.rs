//! Hardware-faithful [`CartridgeView`] builder translating `.crt` `CHIP` packets into 6502 memory views.

use crate::parser::cartridge::{self, CartridgeDetection, CartridgeVectorKind, ImportProfile};
use crate::parser::crt::format::{CrtChip, CrtHeader, CrtMachine, parse_crt_chips};
use crate::parser::crt::registry::{
    BootLayout, C64CartBootMode, C128CartLayout, Plus4CartLayout, Vic20CartLayout,
    c128_hardware_spec, hardware_spec, plus4_hardware_spec, vic20_hardware_spec,
};
use crate::state::{Addr, System};
use anyhow::Result;
use std::collections::BTreeMap;

/// Standard `8 KiB` ROM bank size in bytes (`0x2000`).
const BANK_8K_LEN: usize = 0x2000;

/// Standard `4 KiB` ROM half-bank size in bytes (`0x1000`).
const BANK_4K_LEN: usize = 0x1000;

/// Standard `16 KiB` combined `ROML+ROMH` bank size in bytes (`0x4000`).
const BANK_16K_LEN: usize = 0x4000;

/// Standard `32 KiB` combined Function ROM / Plus/4 cartridge size in bytes (`0x8000`).
const BANK_32K_LEN: usize = 0x8000;

/// Standard `32 KiB` EPROM size for `Final Cartridge Plus` (`0x8000`).
const FC_PLUS_EPROM_LEN: usize = 0x8000;

/// Controls whether cartridge entry-point detection runs on a synthesized view.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DetectionMode {
    /// Run system-scoped cartridge detection and default `suggested_system` when unmatched.
    ForSystem(System),
    /// Leave [`CartridgeDetection::default()`] (`Standard`) for unsupported or disabled carts.
    None,
}

/// Accumulated `ROML` and `ROMH` halves for a single cartridge bank.
#[derive(Default)]
struct BankHalves {
    /// Optional `ROML` (`$8000-$9FFF`) bytes.
    roml: Option<Vec<u8>>,
    /// Optional `ROMH` (`$A000-$BFFF` or `$E000-$FFFF`) bytes.
    romh: Option<Vec<u8>>,
    /// Chip memory type (`0` = ROM, `1` = RAM, `2` = Flash).
    chip_type: u16,
    /// Fallback raw chips if a bank carries unexpected sizes or addresses.
    extra: Vec<CrtChip>,
}

/// A loadable contiguous 6502 memory view synthesized from one or more `.crt` `CHIP` packets.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CartridgeView {
    /// Human-readable label shown in `CrtBankPickerDialog` (e.g., `"ROMH (Ultimax Boot)"`).
    pub label: String,
    /// Bank index for display and sorting.
    pub bank: u16,
    /// Chip memory type (`0` = ROM, `1` = RAM, `2` = Flash, `3` = EEPROM).
    pub chip_type: u16,
    /// Effective 6502 load address in memory (`$8000`, `$A000`, `$E000`, `$F000`, etc.).
    pub origin: u16,
    /// Contiguous ROM bytes mapped at [`Self::origin`].
    pub data: Vec<u8>,
    /// `true` for the view that executes at machine power-on / reset.
    pub is_boot_view: bool,
    /// Detected cartridge import profile and entry point for this view.
    pub detection: CartridgeDetection,
}

/// Parsed cartridge container source from a `.crt` file or magic-verified PRG-headed dump.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CartridgeLoadSource {
    /// Standard 64-byte VICE `.crt` container parsed cleanly by [`parse_crt_chips`].
    ViceCrt(CrtHeader),
    /// PRG-headed raw cartridge (`[origin_lo, origin_hi, payload...]`) with verified magic bytes.
    PrgCartridge(Box<CartridgeView>),
}

/// Parses a `.crt` byte slice as a VICE container, falling back to magic-verified PRG-headed cartridges.
///
/// Calls [`parse_crt_chips`] first. Only when container parsing fails does it inspect `data` for a
/// 2-byte little-endian PRG load header (`$8000`, `$A000`, or `$C000`) whose payload matches an
/// explicit `CBM80`, `A0CBM`, or `CBM` signature via [`cartridge::detect_prg_cartridge`]. Otherwise,
/// it returns the original [`parse_crt_chips`] error verbatim.
///
/// # Errors
///
/// Returns the original [`parse_crt_chips`] error if `data` is neither a valid VICE `.crt`
/// container nor a PRG-headed cartridge of at least 11 bytes at `$8000`, `$A000`, or `$C000`
/// carrying a verified cartridge magic signature.
pub fn parse_crt_or_prg_cartridge(data: &[u8]) -> Result<CartridgeLoadSource> {
    match parse_crt_chips(data) {
        Ok(header) => Ok(CartridgeLoadSource::ViceCrt(header)),
        Err(crt_err) => {
            if data.len() >= 11
                && let (Some(&lo), Some(&hi), Some(payload)) =
                    (data.first(), data.get(1), data.get(2..))
            {
                let origin = u16::from_le_bytes([lo, hi]);
                if matches!(origin, 0x8000 | 0xA000 | 0xC000) {
                    let detection = cartridge::detect_prg_cartridge(payload, Addr(origin));
                    if detection.profile.has_magic_signature() {
                        return Ok(CartridgeLoadSource::PrgCartridge(Box::new(CartridgeView {
                            label: format!("PRG (${origin:04X})"),
                            bank: 0,
                            chip_type: 0,
                            origin,
                            data: payload.to_vec(),
                            is_boot_view: true,
                            detection,
                        })));
                    }
                }
            }
            Err(crt_err)
        }
    }
}

/// Converts a parsed `.crt` image into loadable [`CartridgeView`]s using the machine hardware registry.
///
/// Supports C64 (`0..=87`), VIC-20 (`0..=10`), C128 (`0..=5`), and Plus/4 (`0..=4`) hardware
/// layouts, while `Cbm2` and C64 [`C64CartBootMode::DisabledOrPassthrough`] cartridges emit raw
/// passthrough views (with diagnostic hints on C64 passthrough / headerless `$8000` boot views).
#[must_use]
pub fn build_cartridge_views(header: &CrtHeader) -> Vec<CartridgeView> {
    let mut views = match header.machine {
        CrtMachine::C64 => build_c64_views(header),
        CrtMachine::Vic20 => build_vic20_views(header),
        CrtMachine::C128 => build_c128_views(header),
        CrtMachine::Plus4 => build_plus4_views(header),
        CrtMachine::Cbm2 => build_passthrough_views(&header.chips, &DetectionMode::None),
    };

    ensure_boot_view(&mut views);
    views
}

/// Returns the primary boot [`CartridgeView`] from `views`, falling back to the first view.
///
/// Selects the first entry where `is_boot_view` is `true`, or `views.first()` if none is marked.
/// Returns `None` when `views` is empty.
#[must_use]
pub fn select_boot_view(views: &[CartridgeView]) -> Option<&CartridgeView> {
    views
        .iter()
        .find(|v| v.is_boot_view)
        .or_else(|| views.first())
}

/// Builds C64 [`CartridgeView`]s using the 88-entry C64 hardware registry and Tier 2B hints.
fn build_c64_views(header: &CrtHeader) -> Vec<CartridgeView> {
    let Some(spec) = hardware_spec(header.hardware_type) else {
        return build_passthrough_views(&header.chips, &DetectionMode::None);
    };

    if spec.boot_mode == C64CartBootMode::DisabledOrPassthrough {
        let mut views = build_passthrough_views(&header.chips, &DetectionMode::None);
        for view in &mut views {
            view.detection.suggested_system = Some(System::C64);
            view.detection.summary =
                Some("Passthrough/freezer cart (boots via NMI/switch, not reset)".to_string());
        }
        ensure_boot_view(&mut views);
        return views;
    }

    let c64_mode = DetectionMode::ForSystem(System::C64);
    let mut views = match spec.layout {
        BootLayout::Generic => build_generic_views(header, &c64_mode),
        BootLayout::SingleWindow8K { boot_bank } => {
            build_single_window_8k_views(&header.chips, boot_bank, &c64_mode)
        }
        BootLayout::SingleWindow16K { boot_bank } => {
            build_single_window_16k_views(header.hardware_type, &header.chips, boot_bank, &c64_mode)
        }
        BootLayout::UltimaxRomH { boot_bank } => {
            build_ultimax_romh_views(header.hardware_type, &header.chips, boot_bank, &c64_mode)
        }
        BootLayout::UltimaxRemappedRomH { boot_bank } => {
            build_ultimax_remapped_romh_views(&header.chips, boot_bank, &c64_mode)
        }
        BootLayout::UltimaxDualWindowAllBanks { boot_bank } => {
            build_ultimax_dual_window_views(&header.chips, boot_bank, &c64_mode)
        }
        BootLayout::FinalCartridgePlus => {
            build_final_cartridge_plus_views(&header.chips, &c64_mode)
        }
        BootLayout::Zaxxon => build_zaxxon_views(&header.chips, &c64_mode),
        BootLayout::FunPlay => build_fun_play_views(&header.chips, &c64_mode),
        BootLayout::Ocean => build_ocean_views(header, &c64_mode),
    };

    // Guarantee a single deterministic boot view even for sparse `.crt` images
    // that omit the nominal hardware `boot_bank` (for example, sparse EasyFlash dumps).
    ensure_boot_view(&mut views);

    for view in &mut views {
        if view.is_boot_view
            && view.origin == 0x8000
            && view.detection.profile == ImportProfile::Standard
            && view.detection.summary.is_none()
        {
            view.detection.suggested_system.get_or_insert(System::C64);
            view.detection.summary =
                Some("No CBM80 header at $8000 (manual SYS/non-autostart ROM)".to_string());
        }
    }

    views
}

/// Constructs a single [`CartridgeView`], optionally running system-scoped cartridge detection.
fn make_view(
    label: impl Into<String>,
    bank: u16,
    chip_type: u16,
    origin: u16,
    data: Vec<u8>,
    is_boot_view: bool,
    detection_mode: &DetectionMode,
) -> CartridgeView {
    let detection = match detection_mode {
        DetectionMode::ForSystem(system) => {
            let mut det = cartridge::detect_at_origin_for_system(&data, Addr(origin), Some(system));
            if det.suggested_system.is_none() {
                det.suggested_system = Some(system.clone());
            }
            det
        }
        DetectionMode::None => CartridgeDetection::default(),
    };

    CartridgeView {
        label: label.into(),
        bank,
        chip_type,
        origin,
        data,
        is_boot_view,
        detection,
    }
}

/// Ensures at least one view is marked `is_boot_view` when `views` is non-empty,
/// and at most one view carries `is_boot_view = true`.
fn ensure_boot_view(views: &mut [CartridgeView]) {
    let mut found_boot = false;
    for view in views.iter_mut() {
        if view.is_boot_view {
            if found_boot {
                view.is_boot_view = false;
            } else {
                found_boot = true;
            }
        }
    }

    if !found_boot && let Some(first) = views.first_mut() {
        first.is_boot_view = true;
    }
}

/// Marks the selected index as the sole boot view when `boot_idx` is `Some`.
fn set_boot_view_at(views: &mut [CartridgeView], boot_idx: Option<usize>) {
    let Some(idx) = boot_idx else {
        return;
    };
    for (i, view) in views.iter_mut().enumerate() {
        view.is_boot_view = i == idx;
    }
}

/// Combined `ROML` (`$8000`) + `ROMH` (`$C000`) bank produced by [`try_merge_8000_c000_16k`].
struct MergedBank {
    data: Vec<u8>,
    chip_type: u16,
}

/// Merges a `[first, second]` bank pair when `low` is `16 KiB` (`0x4000`) at `$8000`
/// and `high` is at `$C000` within `<= 16 KiB`, returning a [`MergedBank`].
fn try_merge_8000_c000_16k(bank_chips: &[&CrtChip]) -> Option<MergedBank> {
    let [first, second] = bank_chips else {
        return None;
    };
    let (low, high) = if first.load_address <= second.load_address {
        (first, second)
    } else {
        (second, first)
    };
    // Require an exact 16 KiB low bank so sub-sized ROMs do not leave an unmapped hole
    // before `$C000`, and cap the high bank at 16 KiB so the merged view never overflows `$FFFF`.
    if low.load_address != 0x8000
        || high.load_address != 0xC000
        || low.data.len() != BANK_16K_LEN
        || high.data.len() > BANK_16K_LEN
    {
        return None;
    }

    let mut data = Vec::with_capacity(low.data.len() + high.data.len());
    data.extend_from_slice(&low.data);
    data.extend_from_slice(&high.data);
    Some(MergedBank {
        data,
        chip_type: low.chip_type,
    })
}

/// Groups `chips` by `bank`, merges contiguous `16 KiB` `$8000` + `$C000` pairs into `32 KiB`
/// views via [`try_merge_8000_c000_16k`], and emits labeled [`CartridgeView`]s.
fn build_banked_16k_or_32k_views(
    chips: &[CrtChip],
    detection_mode: &DetectionMode,
    merged_label: impl Fn(u16) -> String,
    single_label: impl Fn(u16, &CrtChip) -> String,
) -> Vec<CartridgeView> {
    let mut by_bank: BTreeMap<u16, Vec<&CrtChip>> = BTreeMap::new();
    for chip in chips {
        by_bank.entry(chip.bank).or_default().push(chip);
    }

    let mut views = Vec::new();
    for (bank, bank_chips) in by_bank {
        if let Some(merged) = try_merge_8000_c000_16k(&bank_chips) {
            views.push(make_view(
                merged_label(bank),
                bank,
                merged.chip_type,
                0x8000,
                merged.data,
                false,
                detection_mode,
            ));
            continue;
        }

        for chip in bank_chips {
            views.push(make_view(
                single_label(bank, chip),
                bank,
                chip.chip_type,
                chip.load_address,
                chip.data.clone(),
                false,
                detection_mode,
            ));
        }
    }
    views
}

/// Builds VIC-20 [`CartridgeView`]s (`0..=10`), keeping disjoint blocks separate and
/// remapping `Mikro Assembler` (ID `8`) `bank 1` from `$6000` to `$A000`.
///
/// Marks the primary boot view by preferring an `$A000` [`ImportProfile::Vic20A0Cbm`] match,
/// falling back to `$A000` `bank 0`, then any `$A000` view.
fn build_vic20_views(header: &CrtHeader) -> Vec<CartridgeView> {
    let layout = vic20_hardware_spec(header.hardware_type).map(|s| s.layout);
    let detection_mode = DetectionMode::ForSystem(System::Vic20);

    let mut views: Vec<CartridgeView> = header
        .chips
        .iter()
        .enumerate()
        .map(|(idx, chip)| {
            // VICE encodes both 4 KiB Mikro Assembler (ID 8) chips at `$6000`,
            // while hardware maps bank 1 (or the second 4 KiB chip) at `$A000-$AFFF`.
            let is_mikro_bank1 = matches!(layout, Some(Vic20CartLayout::MikroAssembler))
                && chip.load_address == 0x6000
                && (chip.bank == 1
                    || (idx == 1
                        && chip.data.len() == BANK_4K_LEN
                        && header
                            .chips
                            .first()
                            .is_some_and(|c| c.load_address == 0x6000 && c.bank == 0)));
            let origin = if is_mikro_bank1 {
                0xA000
            } else {
                chip.load_address
            };

            let label = match origin {
                0x0400 => "Block 0 ($0400)".to_string(),
                0x2000 => "Block 1 ($2000)".to_string(),
                0x4000 => "Block 2 ($4000)".to_string(),
                0x6000 => "Block 3 ($6000)".to_string(),
                0x9800 => "ROM ($9800)".to_string(),
                0xA000 => "Block 5 ($A000)".to_string(),
                other => format!("Block (${other:04X})"),
            };

            make_view(
                label,
                chip.bank,
                chip.chip_type,
                origin,
                chip.data.clone(),
                false,
                &detection_mode,
            )
        })
        .collect();

    let boot_idx = views
        .iter()
        .position(|v| v.origin == 0xA000 && v.detection.profile == ImportProfile::Vic20A0Cbm)
        .or_else(|| views.iter().position(|v| v.origin == 0xA000 && v.bank == 0))
        .or_else(|| views.iter().position(|v| v.origin == 0xA000));

    if let Some(idx) = boot_idx {
        set_boot_view_at(&mut views, Some(idx));
        if let Some(boot_view) = views.get_mut(idx) {
            boot_view.label = if boot_view.detection.profile == ImportProfile::Vic20A0Cbm {
                "Block 5 (A0CBM Boot)".to_string()
            } else {
                "Block 5 ($A000 Boot)".to_string()
            };
        }
    } else {
        ensure_boot_view(&mut views);
    }

    views
}

/// Builds Commodore 128 [`CartridgeView`]s (`0..=5`), merging contiguous `16 KiB`
/// `$8000` + `$C000` halves and handling `Comal 80 (C128)` at `$C000`.
fn build_c128_views(header: &CrtHeader) -> Vec<CartridgeView> {
    let detection_mode = DetectionMode::ForSystem(System::C128);
    let Some(spec) = c128_hardware_spec(header.hardware_type) else {
        return build_passthrough_views(&header.chips, &detection_mode);
    };

    match spec.layout {
        C128CartLayout::Comal80RomH => {
            let mut boot_assigned = false;
            let mut views: Vec<CartridgeView> = header
                .chips
                .iter()
                .map(|chip| {
                    // VICE `Comal 80 (C128)` dumps may tag 16 KiB `ROMH` chips at `$8000`, whereas
                    // real C128 hardware maps `Comal 80` in `ROMH` at `$C000-$FFFF`.
                    let origin = if chip.load_address == 0xC000
                        || (chip.load_address == 0x8000 && chip.data.len() <= BANK_16K_LEN)
                    {
                        0xC000
                    } else {
                        chip.load_address
                    };
                    let is_boot = !boot_assigned && chip.bank == 0;
                    if is_boot {
                        boot_assigned = true;
                    }
                    let label = if is_boot {
                        "ROMH (Comal 80 Boot)"
                    } else {
                        "ROMH (Comal 80)"
                    };
                    make_view(
                        label,
                        chip.bank,
                        chip.chip_type,
                        origin,
                        chip.data.clone(),
                        is_boot,
                        &detection_mode,
                    )
                })
                .collect();
            ensure_boot_view(&mut views);
            views
        }
        C128CartLayout::FunctionRom => {
            let mut views = build_banked_16k_or_32k_views(
                &header.chips,
                &detection_mode,
                |_| "ROML+ROMH (32K Function ROM)".to_string(),
                |_, chip| {
                    if chip.load_address == 0x8000 && chip.data.len() >= BANK_32K_LEN {
                        "ROML+ROMH (32K Function ROM)".to_string()
                    } else if chip.load_address == 0xC000 {
                        "ROMH (Function ROM)".to_string()
                    } else if chip.load_address == 0x8000 {
                        "ROML (Function ROM)".to_string()
                    } else {
                        format!("CHIP (${:04X})", chip.load_address)
                    }
                },
            );

            let boot_idx = views
                .iter()
                .position(|v| v.bank == 0 && v.detection.profile == ImportProfile::C128FunctionRom)
                .or_else(|| views.iter().position(|v| v.bank == 0 && v.origin == 0x8000))
                .or_else(|| {
                    views
                        .iter()
                        .position(|v| v.detection.profile == ImportProfile::C128FunctionRom)
                })
                .or_else(|| views.iter().position(|v| v.origin == 0x8000));

            set_boot_view_at(&mut views, boot_idx);
            ensure_boot_view(&mut views);
            views
        }
    }
}

/// Builds Commodore Plus/4 [`CartridgeView`]s (`0..=4`), distinguishing `C1`/`C2`
/// slots and merging contiguous `16 KiB` `$8000` + `$C000` halves.
fn build_plus4_views(header: &CrtHeader) -> Vec<CartridgeView> {
    let detection_mode = DetectionMode::ForSystem(System::Plus4);
    let Some(spec) = plus4_hardware_spec(header.hardware_type) else {
        return build_passthrough_views(&header.chips, &detection_mode);
    };

    let mut views = match spec.layout {
        Plus4CartLayout::GenericC1C2 => build_banked_16k_or_32k_views(
            &header.chips,
            &detection_mode,
            |bank| match bank {
                0 => "C1LO+C1HI (32K)".to_string(),
                1 => "C2LO+C2HI (32K)".to_string(),
                _ => "Bank (32K)".to_string(),
            },
            |bank, chip| match (bank, chip.load_address) {
                (0, 0x8000) if chip.data.len() >= BANK_32K_LEN => "C1LO+C1HI (32K)".to_string(),
                (1, 0x8000) if chip.data.len() >= BANK_32K_LEN => "C2LO+C2HI (32K)".to_string(),
                (0, 0x8000) => "C1LO".to_string(),
                (0, 0xC000) => "C1HI".to_string(),
                (1, 0x8000) => "C2LO".to_string(),
                (1, 0xC000) => "C2HI".to_string(),
                (_, 0x8000) if chip.data.len() >= BANK_32K_LEN => "Bank (32K)".to_string(),
                (_, 0x8000) => "LO".to_string(),
                (_, 0xC000) => "HI".to_string(),
                (_, addr) => format!("CHIP (${addr:04X})"),
            },
        ),
        Plus4CartLayout::Banked32K => build_banked_16k_or_32k_views(
            &header.chips,
            &detection_mode,
            |_| "Bank (32K)".to_string(),
            |_, chip| match chip.load_address {
                0x8000 if chip.data.len() >= BANK_32K_LEN => "Bank (32K)".to_string(),
                0x8000 => "LO (16K)".to_string(),
                0xC000 => "HI (16K)".to_string(),
                addr => format!("CHIP (${addr:04X})"),
            },
        ),
        Plus4CartLayout::MagicCart => header
            .chips
            .iter()
            .map(|chip| {
                let label = if chip.bank == 0 && chip.load_address == 0x8000 {
                    "Magic Cart (Boot)"
                } else {
                    "Magic Cart"
                };
                make_view(
                    label,
                    chip.bank,
                    chip.chip_type,
                    chip.load_address,
                    chip.data.clone(),
                    false,
                    &detection_mode,
                )
            })
            .collect(),
        Plus4CartLayout::Speedy8K => header
            .chips
            .iter()
            .map(|chip| {
                make_view(
                    "Speedy (8K)",
                    chip.bank,
                    chip.chip_type,
                    chip.load_address,
                    chip.data.clone(),
                    false,
                    &detection_mode,
                )
            })
            .collect(),
    };

    let boot_idx = views
        .iter()
        .position(|v| {
            v.bank == 0
                && v.origin == 0x8000
                && v.detection.profile == ImportProfile::Plus4Cartridge
        })
        .or_else(|| views.iter().position(|v| v.bank == 0 && v.origin == 0x8000))
        .or_else(|| views.iter().position(|v| v.origin == 0x8000));

    set_boot_view_at(&mut views, boot_idx);
    ensure_boot_view(&mut views);
    views
}

/// Emits one [`CartridgeView`] per `CHIP` at its raw `load_address`.
fn build_passthrough_views(
    chips: &[CrtChip],
    detection_mode: &DetectionMode,
) -> Vec<CartridgeView> {
    chips
        .iter()
        .enumerate()
        .map(|(idx, chip)| {
            make_view(
                format!("CHIP (${:04X})", chip.load_address),
                chip.bank,
                chip.chip_type,
                chip.load_address,
                chip.data.clone(),
                idx == 0,
                detection_mode,
            )
        })
        .collect()
}

/// Handles Generic C64 cartridges (ID `0`): `8 KiB`, `16 KiB`, split `16 KiB`, and `Ultimax`.
fn build_generic_views(header: &CrtHeader, detection_mode: &DetectionMode) -> Vec<CartridgeView> {
    if let [first, second] = header.chips.as_slice() {
        let (low, high) = if first.load_address <= second.load_address {
            (first, second)
        } else {
            (second, first)
        };

        // Split 16 KiB Game ($8000 + $A000) merges into one contiguous $8000-$BFFF view.
        if low.load_address == 0x8000
            && high.load_address == 0xA000
            && low.data.len() == BANK_8K_LEN
        {
            let mut merged = Vec::with_capacity(low.data.len() + high.data.len());
            merged.extend_from_slice(&low.data);
            merged.extend_from_slice(&high.data);
            return vec![make_view(
                "ROML+ROMH (16K Game)",
                low.bank,
                low.chip_type,
                0x8000,
                merged,
                true,
                detection_mode,
            )];
        }

        // 16 KiB Ultimax ($8000 + $E000/$F000/$F800) must stay disjoint to avoid fake $A000-$DFFF padding.
        if low.load_address == 0x8000 && high.load_address >= 0xE000 {
            return vec![
                make_view(
                    "ROMH (Ultimax Boot)",
                    high.bank,
                    high.chip_type,
                    high.load_address,
                    high.data.clone(),
                    true,
                    detection_mode,
                ),
                make_view(
                    "ROML (Ultimax)",
                    low.bank,
                    low.chip_type,
                    low.load_address,
                    low.data.clone(),
                    false,
                    detection_mode,
                ),
            ];
        }
    }

    let is_ultimax_header = header.exrom == 1 && header.game == 0;
    let boot_idx = if is_ultimax_header {
        header
            .chips
            .iter()
            .position(|c| c.load_address >= 0xE000)
            .unwrap_or(0)
    } else {
        0
    };

    header
        .chips
        .iter()
        .enumerate()
        .map(|(idx, chip)| {
            let label = if chip.load_address >= 0xE000 {
                if idx == boot_idx {
                    "ROMH (Ultimax Boot)"
                } else {
                    "ROMH (Ultimax)"
                }
            } else if chip.load_address == 0x8000 && chip.data.len() > BANK_8K_LEN {
                "ROML+ROMH (16K Game)"
            } else {
                "ROML (8K Game)"
            };

            make_view(
                label,
                chip.bank,
                chip.chip_type,
                chip.load_address,
                chip.data.clone(),
                idx == boot_idx,
                detection_mode,
            )
        })
        .collect()
}

/// Handles banked `8 KiB` cartridges (`SingleWindow8K`).
fn build_single_window_8k_views(
    chips: &[CrtChip],
    boot_bank: u16,
    detection_mode: &DetectionMode,
) -> Vec<CartridgeView> {
    let mut boot_assigned = false;
    chips
        .iter()
        .map(|chip| {
            let is_boot = !boot_assigned && chip.bank == boot_bank;
            if is_boot {
                boot_assigned = true;
            }
            let label = if is_boot {
                "ROML (Boot)"
            } else if chip.data.len() > BANK_8K_LEN {
                "ROML+ROMH"
            } else {
                "ROML"
            };
            make_view(
                label,
                chip.bank,
                chip.chip_type,
                chip.load_address,
                chip.data.clone(),
                is_boot,
                detection_mode,
            )
        })
        .collect()
}

/// Handles banked `16 KiB` cartridges (`SingleWindow16K`), merging split `$8000`+`$A000` pairs.
fn build_single_window_16k_views(
    hardware_type: u16,
    chips: &[CrtChip],
    boot_bank: u16,
    detection_mode: &DetectionMode,
) -> Vec<CartridgeView> {
    // Super Snapshot V4 (ID 40) also appears in VICE as 4 x 8 KiB CHIPs all tagged $8000 (banks 0..=3),
    // where banks (0, 1) form 16 KiB bank 0 and banks (2, 3) form 16 KiB bank 1.
    if hardware_type == 40
        && chips.len() == 4
        && chips.iter().enumerate().all(|(i, c)| {
            usize::from(c.bank) == i && c.load_address == 0x8000 && c.data.len() == BANK_8K_LEN
        })
        && let [c0, c1, c2, c3] = chips
    {
        let mut bank0 = Vec::with_capacity(BANK_16K_LEN);
        bank0.extend_from_slice(&c0.data);
        bank0.extend_from_slice(&c1.data);

        let mut bank1 = Vec::with_capacity(BANK_16K_LEN);
        bank1.extend_from_slice(&c2.data);
        bank1.extend_from_slice(&c3.data);

        return vec![
            make_view(
                "ROML+ROMH (16K)",
                0,
                c0.chip_type,
                0x8000,
                bank0,
                boot_bank == 0,
                detection_mode,
            ),
            make_view(
                "ROML+ROMH (16K Boot)",
                1,
                c2.chip_type,
                0x8000,
                bank1,
                boot_bank == 1,
                detection_mode,
            ),
        ];
    }

    let mut by_bank: BTreeMap<u16, Vec<&CrtChip>> = BTreeMap::new();
    for chip in chips {
        by_bank.entry(chip.bank).or_default().push(chip);
    }

    let mut views = Vec::new();
    let mut boot_assigned = false;

    for (bank, bank_chips) in by_bank {
        if let [first, second] = bank_chips.as_slice() {
            let (low, high) = if first.load_address <= second.load_address {
                (first, second)
            } else {
                (second, first)
            };

            if low.load_address == 0x8000
                && high.load_address == 0xA000
                && low.data.len() == BANK_8K_LEN
            {
                let mut merged = Vec::with_capacity(low.data.len() + high.data.len());
                merged.extend_from_slice(&low.data);
                merged.extend_from_slice(&high.data);
                let is_boot = !boot_assigned && bank == boot_bank;
                if is_boot {
                    boot_assigned = true;
                }
                let label = if is_boot {
                    "ROML+ROMH (16K Boot)"
                } else {
                    "ROML+ROMH (16K)"
                };
                views.push(make_view(
                    label,
                    bank,
                    low.chip_type,
                    0x8000,
                    merged,
                    is_boot,
                    detection_mode,
                ));
                continue;
            }
        }

        for chip in bank_chips {
            let is_boot = !boot_assigned && bank == boot_bank;
            if is_boot {
                boot_assigned = true;
            }
            let label = if chip.load_address == 0x8000 && chip.data.len() >= BANK_16K_LEN {
                if is_boot {
                    "ROML+ROMH (16K Boot)"
                } else {
                    "ROML+ROMH (16K)"
                }
            } else if chip.load_address == 0xA000 {
                "ROMH (8K)"
            } else if is_boot {
                "ROML (Boot)"
            } else {
                "ROML"
            };

            views.push(make_view(
                label,
                bank,
                chip.chip_type,
                chip.load_address,
                chip.data.clone(),
                is_boot,
                detection_mode,
            ));
        }
    }

    views
}

/// Handles Ultimax `ROMH`-booting cartridges (`Magic Formel`, `Formel 64`, `Snapshot 64`,
/// `Stardos`, `MAX Basic`, `Partner 64`, `Profi-DOS`, `Game Killer`, `EXOS`, `IEEE Flash! 64`).
fn build_ultimax_romh_views(
    hardware_type: u16,
    chips: &[CrtChip],
    boot_bank: u16,
    detection_mode: &DetectionMode,
) -> Vec<CartridgeView> {
    // Stardos (31), MAX Basic (61), Partner 64 (78), and Profi-DOS (84) may store two Bank 0
    // 8 KiB CHIPs (either $8000 + $E000 or both tagged $8000, where chip 0 = ROML and chip 1 = ROMH).
    if let [c0, c1] = chips
        && c0.bank == 0
        && c1.bank == 0
        && c0.data.len() == BANK_8K_LEN
        && c1.data.len() == BANK_8K_LEN
    {
        let (roml, romh) = if c0.load_address == 0xE000 && c1.load_address != 0xE000 {
            (c1, c0)
        } else {
            (c0, c1)
        };

        return vec![
            make_view(
                "ROMH (Ultimax Boot)",
                romh.bank,
                romh.chip_type,
                0xE000,
                romh.data.clone(),
                true,
                detection_mode,
            ),
            make_view(
                "ROML (Ultimax)",
                roml.bank,
                roml.chip_type,
                0x8000,
                roml.data.clone(),
                false,
                detection_mode,
            ),
        ];
    }

    let mut boot_assigned = false;
    chips
        .iter()
        .map(|chip| {
            // Snapshot 64 (ID 47) uses a 4 KiB ROM mirrored across $E000-$FFFF via A12 ignore.
            let data = if hardware_type == 47 && chip.data.len() == BANK_4K_LEN {
                let mut mirrored = Vec::with_capacity(BANK_8K_LEN);
                mirrored.extend_from_slice(&chip.data);
                mirrored.extend_from_slice(&chip.data);
                mirrored
            } else {
                chip.data.clone()
            };

            // Some Ultimax `.crt` images (e.g., `Formel 64`, ID 56) tag CHIP load_address as
            // `$8000`, and a mirrored 4 KiB Snapshot 64 image may be tagged at `$F000`; map at
            // `$E000` whenever the final view would sit below `$E000` or overflow `$FFFF`.
            let origin = if chip.load_address >= 0xE000
                && usize::from(chip.load_address) + data.len() <= 0x1_0000
            {
                chip.load_address
            } else {
                0xE000
            };

            let is_boot = !boot_assigned && chip.bank == boot_bank;
            if is_boot {
                boot_assigned = true;
            }
            let label = if is_boot {
                "ROMH (Ultimax Boot)"
            } else {
                "ROMH (Ultimax)"
            };

            make_view(
                label,
                chip.bank,
                chip.chip_type,
                origin,
                data,
                is_boot,
                detection_mode,
            )
        })
        .collect()
}

/// Groups `CHIP`s into `ROML`/`ROMH` bank halves for `UltimaxRemappedRomH` and `MultiMAX`.
#[must_use]
fn group_bank_halves(chips: &[CrtChip]) -> BTreeMap<u16, BankHalves> {
    let mut banks: BTreeMap<u16, BankHalves> = BTreeMap::new();

    for chip in chips {
        let entry = banks.entry(chip.bank).or_default();
        entry.chip_type = chip.chip_type;

        if chip.load_address == 0x8000
            && chip.data.len() >= BANK_16K_LEN
            && let (Some(roml_slice), Some(romh_slice)) = (
                chip.data.get(..BANK_8K_LEN),
                chip.data.get(BANK_8K_LEN..BANK_16K_LEN),
            )
        {
            entry.roml = Some(roml_slice.to_vec());
            entry.romh = Some(romh_slice.to_vec());
            continue;
        }

        if chip.load_address == 0x8000 && chip.data.len() <= BANK_8K_LEN {
            entry.roml = Some(chip.data.clone());
        } else if chip.load_address == 0xA000 || chip.load_address >= 0xE000 {
            entry.romh = Some(chip.data.clone());
        } else {
            entry.extra.push(chip.clone());
        }
    }

    banks
}

/// Handles `EasyFlash` (`32`), `Super Snapshot V5` (`20`), and `Blackbox V9` (`71`).
///
/// The `boot_bank` `ROMH` maps to `$E000-$FFFF` in Ultimax mode at power-on (alongside a separate
/// `ROML` `$8000-$9FFF` view), while non-boot banks merge into contiguous `16 KiB` `$8000-$BFFF` views.
fn build_ultimax_remapped_romh_views(
    chips: &[CrtChip],
    boot_bank: u16,
    detection_mode: &DetectionMode,
) -> Vec<CartridgeView> {
    let banks = group_bank_halves(chips);
    let mut views = Vec::new();

    for (bank, halves) in banks {
        if bank == boot_bank {
            if let Some(romh) = halves.romh {
                views.push(make_view(
                    "ROMH (Ultimax Boot)",
                    bank,
                    halves.chip_type,
                    0xE000,
                    romh,
                    true,
                    detection_mode,
                ));
            }
            if let Some(roml) = halves.roml {
                views.push(make_view(
                    "ROML",
                    bank,
                    halves.chip_type,
                    0x8000,
                    roml,
                    false,
                    detection_mode,
                ));
            }
            for chip in halves.extra {
                views.push(make_view(
                    format!("CHIP (${:04X})", chip.load_address),
                    bank,
                    chip.chip_type,
                    chip.load_address,
                    chip.data,
                    false,
                    detection_mode,
                ));
            }
            continue;
        }

        match (halves.roml, halves.romh) {
            (Some(roml), Some(romh)) => {
                // Non-boot 16 KiB banks (such as EasyFlash collection slots) can hold standalone
                // Ultimax games whose `ROMH` embeds a `$FFFA-$FFFF` vector table at `$E000`.
                let has_ultimax_reset = cartridge::detect_ultimax_at_origin(&romh, Addr(0xE000))
                    .is_some_and(|det| {
                        det.vectors.iter().any(|v| {
                            v.kind == CartridgeVectorKind::HardwareReset && v.target_in_rom
                        })
                    });
                let label = if has_ultimax_reset {
                    "ROML+ROMH (16K, Ultimax vectors)"
                } else {
                    "ROML+ROMH (16K)"
                };

                let mut merged = Vec::with_capacity(roml.len() + romh.len());
                merged.extend_from_slice(&roml);
                merged.extend_from_slice(&romh);
                views.push(make_view(
                    label,
                    bank,
                    halves.chip_type,
                    0x8000,
                    merged,
                    false,
                    detection_mode,
                ));
            }
            (Some(roml), None) => {
                views.push(make_view(
                    "ROML (8K)",
                    bank,
                    halves.chip_type,
                    0x8000,
                    roml,
                    false,
                    detection_mode,
                ));
            }
            (None, Some(romh)) => {
                views.push(make_view(
                    "ROMH (8K)",
                    bank,
                    halves.chip_type,
                    0xA000,
                    romh,
                    false,
                    detection_mode,
                ));
            }
            (None, None) => {}
        }

        for chip in halves.extra {
            views.push(make_view(
                format!("CHIP (${:04X})", chip.load_address),
                bank,
                chip.chip_type,
                chip.load_address,
                chip.data,
                false,
                detection_mode,
            ));
        }
    }

    views
}

/// Handles `MultiMAX` (ID `70`): every bank maps `ROMH` (`$E000-$FFFF`) and `ROML` (`$8000-$9FFF`)
/// in permanent Ultimax mode.
fn build_ultimax_dual_window_views(
    chips: &[CrtChip],
    boot_bank: u16,
    detection_mode: &DetectionMode,
) -> Vec<CartridgeView> {
    let banks = group_bank_halves(chips);
    let mut views = Vec::new();
    let mut boot_assigned = false;

    for (bank, halves) in banks {
        if let Some(romh) = halves.romh {
            let is_boot = !boot_assigned && bank == boot_bank;
            if is_boot {
                boot_assigned = true;
            }
            let label = if is_boot {
                "ROMH (Ultimax Boot)"
            } else {
                "ROMH (Ultimax)"
            };
            views.push(make_view(
                label,
                bank,
                halves.chip_type,
                0xE000,
                romh,
                is_boot,
                detection_mode,
            ));
        }

        if let Some(roml) = halves.roml {
            views.push(make_view(
                "ROML (Ultimax)",
                bank,
                halves.chip_type,
                0x8000,
                roml,
                false,
                detection_mode,
            ));
        }

        for chip in halves.extra {
            views.push(make_view(
                format!("CHIP (${:04X})", chip.load_address),
                bank,
                chip.chip_type,
                chip.load_address,
                chip.data,
                false,
                detection_mode,
            ));
        }
    }

    views
}

/// Handles `Final Cartridge Plus` (ID `29`): extracts `$2000..$4000` -> `$E000` (`Ultimax Boot`)
/// and `$4000..$8000` -> `$8000-$BFFF` (`ROML+ROMH`).
fn build_final_cartridge_plus_views(
    chips: &[CrtChip],
    detection_mode: &DetectionMode,
) -> Vec<CartridgeView> {
    let mut views = Vec::new();

    for (idx, chip) in chips.iter().enumerate() {
        if chip.data.len() >= FC_PLUS_EPROM_LEN
            && let (Some(romh_boot), Some(roml_romh)) =
                (chip.data.get(0x2000..0x4000), chip.data.get(0x4000..0x8000))
        {
            views.push(make_view(
                "ROMH (Ultimax Boot)",
                chip.bank,
                chip.chip_type,
                0xE000,
                romh_boot.to_vec(),
                idx == 0,
                detection_mode,
            ));
            views.push(make_view(
                "ROML+ROMH (16K)",
                chip.bank,
                chip.chip_type,
                0x8000,
                roml_romh.to_vec(),
                false,
                detection_mode,
            ));
            continue;
        }

        // Truncated / non-standard EPROM fallback without panicking.
        views.push(make_view(
            format!("CHIP (${:04X})", chip.load_address),
            chip.bank,
            chip.chip_type,
            chip.load_address,
            chip.data.clone(),
            idx == 0,
            detection_mode,
        ));
    }

    views
}

/// Handles `Zaxxon` (ID `18`): mirrors the `4 KiB` `$8000` `ROML` across `$8000-$9FFF` and
/// combines it with each `8 KiB` `$A000` `ROMH` bank (`0`, `1`).
fn build_zaxxon_views(chips: &[CrtChip], detection_mode: &DetectionMode) -> Vec<CartridgeView> {
    let roml_chip = chips.iter().find(|c| c.load_address == 0x8000);
    let mut romh_chips: Vec<&CrtChip> = chips.iter().filter(|c| c.load_address == 0xA000).collect();

    let Some(roml) = roml_chip else {
        return build_passthrough_views(chips, detection_mode);
    };
    if romh_chips.is_empty() {
        return build_passthrough_views(chips, detection_mode);
    }

    // Zaxxon's 4 KiB ROML EPROM ignores address line A12, mirroring `$8000-$8FFF` to `$9000-$9FFF`.
    let roml_8k = if roml.data.len() == BANK_4K_LEN {
        let mut mirrored = Vec::with_capacity(BANK_8K_LEN);
        mirrored.extend_from_slice(&roml.data);
        mirrored.extend_from_slice(&roml.data);
        mirrored
    } else if roml.data.len() == BANK_8K_LEN {
        roml.data.clone()
    } else {
        return build_passthrough_views(chips, detection_mode);
    };

    romh_chips.sort_by_key(|c| c.bank);

    let mut boot_assigned = false;
    romh_chips
        .into_iter()
        .map(|romh| {
            let mut merged = Vec::with_capacity(roml_8k.len() + romh.data.len());
            merged.extend_from_slice(&roml_8k);
            merged.extend_from_slice(&romh.data);
            let is_boot = !boot_assigned && romh.bank == 0;
            if is_boot {
                boot_assigned = true;
            }
            let label = if is_boot {
                "ROML+ROMH (Zaxxon Boot)"
            } else {
                "ROML+ROMH (Zaxxon)"
            };
            make_view(
                label,
                romh.bank,
                romh.chip_type,
                0x8000,
                merged,
                is_boot,
                detection_mode,
            )
        })
        .collect()
}

/// Handles `Fun Play` / `Power Play` (ID `7`): unscrambles raw `$DE00` `CHIP.bank` values
/// via `((b >> 3) & 7) | ((b & 1) << 3)` and sorts in logical bank order `0..=15`.
fn build_fun_play_views(chips: &[CrtChip], detection_mode: &DetectionMode) -> Vec<CartridgeView> {
    let mut entries: Vec<(u16, &CrtChip)> = chips
        .iter()
        .map(|chip| {
            let logical_bank = ((chip.bank >> 3) & 0x07) | ((chip.bank & 0x01) << 3);
            (logical_bank, chip)
        })
        .collect();

    entries.sort_by_key(|(logical_bank, _)| *logical_bank);

    let mut boot_assigned = false;
    entries
        .into_iter()
        .map(|(logical_bank, chip)| {
            let is_boot = !boot_assigned && logical_bank == 0;
            if is_boot {
                boot_assigned = true;
            }
            let label = if is_boot { "ROML (Boot)" } else { "ROML" };
            make_view(
                label,
                logical_bank,
                chip.chip_type,
                chip.load_address,
                chip.data.clone(),
                is_boot,
                detection_mode,
            )
        })
        .collect()
}

/// Handles `Ocean` Type 1 (ID `5`):
/// - `<= 128 KiB` (`chips.len() <= 16`, all `@ $8000`, `game == 0`): mirrors each `8 KiB` bank across `$8000-$BFFF`.
/// - `256 KiB` (`0..15` `@ $8000`, `16..31` `@ $A000`): keeps each `8 KiB` bank at its declared origin.
/// - `512 KiB` (`game == 1`, `8 KiB` mode): keeps each `8 KiB` bank at `$8000`.
fn build_ocean_views(header: &CrtHeader, detection_mode: &DetectionMode) -> Vec<CartridgeView> {
    let mirror_to_16k = header.chips.len() <= 16
        && header.game == 0
        && header
            .chips
            .iter()
            .all(|c| c.load_address == 0x8000 && c.data.len() == BANK_8K_LEN);

    let mut boot_assigned = false;
    header
        .chips
        .iter()
        .map(|chip| {
            let (label, data) = if mirror_to_16k {
                let mut mirrored = Vec::with_capacity(BANK_16K_LEN);
                mirrored.extend_from_slice(&chip.data);
                mirrored.extend_from_slice(&chip.data);
                ("ROML+ROMH (16K Mirrored)", mirrored)
            } else if chip.load_address == 0xA000 {
                ("ROMH (8K)", chip.data.clone())
            } else {
                ("ROML (8K)", chip.data.clone())
            };

            let is_boot = !boot_assigned && chip.bank == 0;
            if is_boot {
                boot_assigned = true;
            }

            make_view(
                label,
                chip.bank,
                chip.chip_type,
                chip.load_address,
                data,
                is_boot,
                detection_mode,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::cartridge::ImportProfile;
    use crate::parser::crt::format::{CrtMachine, parse_crt_chips};
    use std::fs;
    use std::path::Path;

    fn make_header(
        machine: CrtMachine,
        hardware_type: u16,
        exrom: u8,
        game: u8,
        chips: Vec<CrtChip>,
    ) -> CrtHeader {
        CrtHeader {
            machine,
            version: 0x0100,
            hardware_type,
            exrom,
            game,
            subtype: 0,
            name: "TEST".to_string(),
            chips,
        }
    }

    fn make_a0cbm_8k(cold: u16, warm: u16, fill: u8) -> Vec<u8> {
        let mut buf = vec![fill; BANK_8K_LEN];
        buf[0..2].copy_from_slice(&cold.to_le_bytes());
        buf[2..4].copy_from_slice(&warm.to_le_bytes());
        buf[4..9].copy_from_slice(b"\x41\x30\xC3\xC2\xCD");
        buf
    }

    fn make_cbm_16k(cold_target: u16, module_id: u8, fill: u8) -> Vec<u8> {
        let mut buf = vec![fill; BANK_16K_LEN];
        buf[0] = 0x4C;
        buf[1..3].copy_from_slice(&cold_target.to_le_bytes());
        buf[3..6].copy_from_slice(&[0x60, 0xEA, 0xEA]);
        buf[6] = module_id;
        buf[7..10].copy_from_slice(b"CBM");
        buf
    }

    fn make_cbm80_8k(cold: u16, warm: u16, fill: u8) -> Vec<u8> {
        let mut buf = vec![fill; BANK_8K_LEN];
        buf[0..2].copy_from_slice(&cold.to_le_bytes());
        buf[2..4].copy_from_slice(&warm.to_le_bytes());
        buf[4..9].copy_from_slice(b"\xC3\xC2\xCD\x38\x30");
        buf
    }

    fn make_ultimax_8k(nmi: u16, reset: u16, irq: u16, fill: u8) -> Vec<u8> {
        let mut buf = vec![fill; BANK_8K_LEN];
        buf[0x1FFA..0x1FFC].copy_from_slice(&nmi.to_le_bytes());
        buf[0x1FFC..0x1FFE].copy_from_slice(&reset.to_le_bytes());
        buf[0x1FFE..0x2000].copy_from_slice(&irq.to_le_bytes());
        buf
    }

    #[test]
    fn build_views_frogger_crt_fixture() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/6502/c64_frogger.crt");
        let data = fs::read(&fixture).expect("read tests/6502/c64_frogger.crt");
        let header = parse_crt_chips(&data).expect("parse frogger crt");
        let views = build_cartridge_views(&header);

        assert_eq!(views.len(), 1);
        assert_eq!(views[0].origin, 0x8000);
        assert_eq!(views[0].data.len(), 0x4000);
        assert!(views[0].is_boot_view);
        assert_eq!(views[0].detection.profile, ImportProfile::C64GenericCbm80);
        assert_eq!(views[0].detection.entry_point, Some(Addr(0x8906)));
    }

    #[test]
    fn build_views_generic_split_16k_and_ultimax_16k() {
        // (a) Split 16K Game ($8000 8K CBM80 + $A000 8K)
        let split_16k = make_header(
            CrtMachine::C64,
            0,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: make_cbm80_8k(0x8010, 0x8020, 0xEA),
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x60; BANK_8K_LEN],
                },
            ],
        );
        let views_16k = build_cartridge_views(&split_16k);
        assert_eq!(views_16k.len(), 1, "split 16K must merge into 1 view");
        assert_eq!(views_16k[0].origin, 0x8000);
        assert_eq!(views_16k[0].data.len(), BANK_16K_LEN);
        assert!(views_16k[0].is_boot_view);
        assert_eq!(
            views_16k[0].detection.profile,
            ImportProfile::C64GenericCbm80
        );

        // (b) 16K Ultimax ($8000 8K + $E000 8K with $FFFC RESET)
        let ultimax_16k = make_header(
            CrtMachine::C64,
            0,
            1,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0xAA; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0xE000,
                    bank: 0,
                    chip_type: 0,
                    data: make_ultimax_8k(0xE200, 0xE100, 0xE300, 0xEA),
                },
            ],
        );
        let views_u16 = build_cartridge_views(&ultimax_16k);
        assert_eq!(views_u16.len(), 2, "16K Ultimax must stay disjoint");
        assert_eq!(views_u16[0].origin, 0xE000);
        assert_eq!(views_u16[0].data.len(), BANK_8K_LEN);
        assert!(views_u16[0].is_boot_view);
        assert_eq!(views_u16[0].detection.profile, ImportProfile::C64Ultimax);
        assert_eq!(views_u16[1].origin, 0x8000);
        assert_eq!(views_u16[1].data.len(), BANK_8K_LEN);
        assert!(!views_u16[1].is_boot_view);

        // (c) 4K Ultimax ($F000)
        let mut rom_4k = vec![0xEA; BANK_4K_LEN];
        rom_4k[0x0FFC..0x0FFE].copy_from_slice(&0xF100u16.to_le_bytes());
        let ultimax_4k = make_header(
            CrtMachine::C64,
            0,
            1,
            0,
            vec![CrtChip {
                load_address: 0xF000,
                bank: 0,
                chip_type: 0,
                data: rom_4k,
            }],
        );
        let views_4k = build_cartridge_views(&ultimax_4k);
        assert_eq!(views_4k.len(), 1);
        assert_eq!(views_4k[0].origin, 0xF000);
        assert!(views_4k[0].is_boot_view);
        assert_eq!(views_4k[0].detection.profile, ImportProfile::C64Ultimax);
        assert_eq!(views_4k[0].detection.entry_point, Some(Addr(0xF100)));
    }

    #[test]
    fn build_views_single_window_8k_boot_banks() {
        // (a) Magic Desk (19), 3 banks @ $8000 -> Bank 0 boot
        let md = make_header(
            CrtMachine::C64,
            19,
            0,
            1,
            (0..3)
                .map(|bank| CrtChip {
                    load_address: 0x8000,
                    bank,
                    chip_type: 0,
                    data: vec![bank as u8; BANK_8K_LEN],
                })
                .collect(),
        );
        let md_views = build_cartridge_views(&md);
        assert_eq!(md_views.len(), 3);
        assert!(md_views[0].is_boot_view);
        assert!(!md_views[1].is_boot_view);

        // (b) Action Replay MK2 (50), MK3 (35), MK4 (30) -> Bank 1 boot
        for id in [50u16, 35, 30] {
            let ar = make_header(
                CrtMachine::C64,
                id,
                0,
                1,
                (0..2)
                    .map(|bank| CrtChip {
                        load_address: 0x8000,
                        bank,
                        chip_type: 0,
                        data: vec![bank as u8; BANK_8K_LEN],
                    })
                    .collect(),
            );
            let views = build_cartridge_views(&ar);
            assert_eq!(views.len(), 2, "AR id={id}");
            assert!(!views[0].is_boot_view, "AR id={id} Bank 0 must not boot");
            assert!(views[1].is_boot_view, "AR id={id} Bank 1 must boot");
        }

        // (c) Freeze Frame MK2 (77), single 16 KiB 0x4000 CHIP @ $8000 -> loads cleanly
        let ff2 = make_header(
            CrtMachine::C64,
            77,
            0,
            1,
            vec![CrtChip {
                load_address: 0x8000,
                bank: 0,
                chip_type: 0,
                data: vec![0xEA; BANK_16K_LEN],
            }],
        );
        let ff2_views = build_cartridge_views(&ff2);
        assert_eq!(ff2_views.len(), 1);
        assert_eq!(ff2_views[0].data.len(), BANK_16K_LEN);
        assert!(ff2_views[0].is_boot_view);
    }

    #[test]
    fn build_views_single_window_16k_merged_and_ss4() {
        // (a) KCS Power (2) & Simons' BASIC (4) split $8000 + $A000 Bank 0 CHIPs
        for id in [2u16, 4] {
            let cart = make_header(
                CrtMachine::C64,
                id,
                0,
                0,
                vec![
                    CrtChip {
                        load_address: 0x8000,
                        bank: 0,
                        chip_type: 0,
                        data: make_cbm80_8k(0x8010, 0x8020, 0x11),
                    },
                    CrtChip {
                        load_address: 0xA000,
                        bank: 0,
                        chip_type: 0,
                        data: vec![0x22; BANK_8K_LEN],
                    },
                ],
            );
            let views = build_cartridge_views(&cart);
            assert_eq!(views.len(), 1, "ID {id} must merge into 1 view");
            assert_eq!(views[0].origin, 0x8000);
            assert_eq!(views[0].data.len(), BANK_16K_LEN);
            assert!(views[0].is_boot_view);
            assert_eq!(views[0].detection.profile, ImportProfile::C64GenericCbm80);
        }

        // (b) Super Snapshot V4 (40) 2x16 KiB banks -> Bank 1 boot
        let ss4_2x16 = make_header(
            CrtMachine::C64,
            40,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x10; BANK_16K_LEN],
                },
                CrtChip {
                    load_address: 0x8000,
                    bank: 1,
                    chip_type: 0,
                    data: vec![0x20; BANK_16K_LEN],
                },
            ],
        );
        let views_2x16 = build_cartridge_views(&ss4_2x16);
        assert_eq!(views_2x16.len(), 2);
        assert!(!views_2x16[0].is_boot_view);
        assert!(views_2x16[1].is_boot_view);

        // Split 4x8 KiB ($8000 + $A000 across banks 0 and 1)
        let ss4_split = make_header(
            CrtMachine::C64,
            40,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x10; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x11; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0x8000,
                    bank: 1,
                    chip_type: 0,
                    data: vec![0x20; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 1,
                    chip_type: 0,
                    data: vec![0x21; BANK_8K_LEN],
                },
            ],
        );
        let views_split = build_cartridge_views(&ss4_split);
        assert_eq!(views_split.len(), 2);
        assert_eq!(views_split[1].bank, 1);
        assert_eq!(views_split[1].data.len(), BANK_16K_LEN);
        assert!(views_split[1].is_boot_view);

        // Split 4x8 KiB all tagged $8000 (banks 0..=3)
        let ss4_4x8k_8000 = make_header(
            CrtMachine::C64,
            40,
            0,
            0,
            (0..4)
                .map(|bank| CrtChip {
                    load_address: 0x8000,
                    bank,
                    chip_type: 0,
                    data: vec![bank as u8; BANK_8K_LEN],
                })
                .collect(),
        );
        let views_4x8k = build_cartridge_views(&ss4_4x8k_8000);
        assert_eq!(views_4x8k.len(), 2);
        assert!(!views_4x8k[0].is_boot_view);
        assert!(views_4x8k[1].is_boot_view);
        assert_eq!(views_4x8k[1].data.len(), BANK_16K_LEN);
    }

    #[test]
    fn build_views_ultimax_remapped_easyflash_and_sparse() {
        // (a) EasyFlash 3 banks (2x8K $8000+$A000 per bank, Bank 0 ROMH has $FFFC RESET)
        let mut ef_chips = Vec::new();
        for bank in 0..3u16 {
            ef_chips.push(CrtChip {
                load_address: 0x8000,
                bank,
                chip_type: 2,
                data: vec![0x10 + bank as u8; BANK_8K_LEN],
            });
            let romh_data = if bank == 0 {
                make_ultimax_8k(0xE200, 0xE100, 0xE300, 0xEA)
            } else {
                vec![0x20 + bank as u8; BANK_8K_LEN]
            };
            ef_chips.push(CrtChip {
                load_address: 0xA000,
                bank,
                chip_type: 2,
                data: romh_data,
            });
        }
        let ef = make_header(CrtMachine::C64, 32, 1, 0, ef_chips);
        let views = build_cartridge_views(&ef);

        // Bank 0 splits into ROMH @ $E000 (boot) + ROML @ $8000; Banks 1 & 2 merge to 16K @ $8000.
        assert_eq!(views.len(), 4);
        assert_eq!(views[0].bank, 0);
        assert_eq!(views[0].origin, 0xE000);
        assert!(views[0].is_boot_view);
        assert_eq!(views[0].detection.profile, ImportProfile::C64Ultimax);
        assert_eq!(views[0].detection.entry_point, Some(Addr(0xE100)));

        assert_eq!(views[1].bank, 0);
        assert_eq!(views[1].origin, 0x8000);
        assert_eq!(views[1].data.len(), BANK_8K_LEN);
        assert!(!views[1].is_boot_view);

        assert_eq!(views[2].bank, 1);
        assert_eq!(views[2].origin, 0x8000);
        assert_eq!(views[2].data.len(), BANK_16K_LEN);
        assert_eq!(views[3].bank, 2);
        assert_eq!(views[3].origin, 0x8000);
        assert_eq!(views[3].data.len(), BANK_16K_LEN);

        // (b) Sparse EasyFlash without Bank 0: Bank 5 ($A000 only) and Bank 2 ($8000+$A000)
        let sparse_ef = make_header(
            CrtMachine::C64,
            32,
            1,
            0,
            vec![
                CrtChip {
                    load_address: 0xA000,
                    bank: 5,
                    chip_type: 2,
                    data: vec![0x55; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0x8000,
                    bank: 2,
                    chip_type: 2,
                    data: vec![0x22; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 2,
                    chip_type: 2,
                    data: vec![0x23; BANK_8K_LEN],
                },
            ],
        );
        let sparse_views = build_cartridge_views(&sparse_ef);
        assert_eq!(sparse_views.len(), 2);
        assert_eq!(sparse_views[0].bank, 2);
        assert_eq!(sparse_views[0].origin, 0x8000);
        assert_eq!(sparse_views[0].data.len(), BANK_16K_LEN);
        assert!(sparse_views[0].is_boot_view);
        assert_eq!(sparse_views[1].bank, 5);
        assert_eq!(sparse_views[1].origin, 0xA000);
        assert_eq!(sparse_views[1].data.len(), BANK_8K_LEN);
    }

    #[test]
    fn build_views_ultimax_remapped_ss5_and_bb9() {
        let mut bank0_16k = vec![0x11; BANK_8K_LEN];
        bank0_16k.extend_from_slice(&make_ultimax_8k(0xE200, 0xE100, 0xE300, 0xEA));
        let mut bank1_16k = vec![0x33; BANK_8K_LEN];
        bank1_16k.extend_from_slice(&make_ultimax_8k(0xE500, 0xE400, 0xE600, 0xEA));

        // (a) Super Snapshot V5 (20): Bank 0 boots ROMH @ $E000
        let ss5 = make_header(
            CrtMachine::C64,
            20,
            1,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: bank0_16k.clone(),
                },
                CrtChip {
                    load_address: 0x8000,
                    bank: 1,
                    chip_type: 0,
                    data: bank1_16k.clone(),
                },
            ],
        );
        let ss5_views = build_cartridge_views(&ss5);
        assert_eq!(ss5_views.len(), 3);
        assert_eq!(ss5_views[0].bank, 0);
        assert_eq!(ss5_views[0].origin, 0xE000);
        assert!(ss5_views[0].is_boot_view);
        assert_eq!(ss5_views[0].detection.profile, ImportProfile::C64Ultimax);
        assert_eq!(ss5_views[0].detection.entry_point, Some(Addr(0xE100)));
        assert_eq!(ss5_views[1].bank, 0);
        assert_eq!(ss5_views[1].origin, 0x8000);
        assert_eq!(ss5_views[2].bank, 1);
        assert_eq!(ss5_views[2].origin, 0x8000);
        assert_eq!(ss5_views[2].data.len(), BANK_16K_LEN);

        // (b) Blackbox V9 (71): Bank 1 boots ROMH @ $E000
        let bb9 = make_header(
            CrtMachine::C64,
            71,
            1,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: bank0_16k,
                },
                CrtChip {
                    load_address: 0x8000,
                    bank: 1,
                    chip_type: 0,
                    data: bank1_16k,
                },
            ],
        );
        let bb9_views = build_cartridge_views(&bb9);
        assert_eq!(bb9_views.len(), 3);
        assert_eq!(bb9_views[0].bank, 0);
        assert_eq!(bb9_views[0].origin, 0x8000);
        assert_eq!(bb9_views[0].data.len(), BANK_16K_LEN);
        assert!(!bb9_views[0].is_boot_view);
        assert_eq!(bb9_views[1].bank, 1);
        assert_eq!(bb9_views[1].origin, 0xE000);
        assert!(bb9_views[1].is_boot_view);
        assert_eq!(bb9_views[1].detection.entry_point, Some(Addr(0xE400)));
        assert_eq!(bb9_views[2].bank, 1);
        assert_eq!(bb9_views[2].origin, 0x8000);
        assert!(!bb9_views[2].is_boot_view);
    }

    #[test]
    fn build_views_ultimax_dual_window_multimax() {
        let mut bank0_16k = vec![0x11; BANK_8K_LEN];
        bank0_16k.extend_from_slice(&make_ultimax_8k(0xE200, 0xE100, 0xE300, 0xEA));
        let mut bank1_16k = vec![0x22; BANK_8K_LEN];
        bank1_16k.extend_from_slice(&make_ultimax_8k(0xE500, 0xE400, 0xE600, 0xEA));

        let mm_16k = make_header(
            CrtMachine::C64,
            70,
            1,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: bank0_16k,
                },
                CrtChip {
                    load_address: 0x8000,
                    bank: 1,
                    chip_type: 0,
                    data: bank1_16k,
                },
            ],
        );
        let views_16k = build_cartridge_views(&mm_16k);
        assert_eq!(views_16k.len(), 4);
        assert_eq!(views_16k[0].origin, 0xE000);
        assert!(views_16k[0].is_boot_view);
        assert_eq!(views_16k[1].origin, 0x8000);
        assert_eq!(views_16k[2].origin, 0xE000);
        assert!(!views_16k[2].is_boot_view);
        assert_eq!(views_16k[3].origin, 0x8000);

        // Split $8000 + $E000 form
        let mm_split = make_header(
            CrtMachine::C64,
            70,
            1,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x11; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0xE000,
                    bank: 0,
                    chip_type: 0,
                    data: make_ultimax_8k(0xE200, 0xE100, 0xE300, 0xEA),
                },
            ],
        );
        let views_split = build_cartridge_views(&mm_split);
        assert_eq!(views_split.len(), 2);
        assert_eq!(views_split[0].origin, 0xE000);
        assert!(views_split[0].is_boot_view);
        assert_eq!(views_split[1].origin, 0x8000);
    }

    #[test]
    fn build_views_ultimax_romh_variants() {
        // (a) Formel 64 (56): 4 banks tagged $8000 -> mapped $E000, Bank 2 boot
        let f64 = make_header(
            CrtMachine::C64,
            56,
            1,
            0,
            (0..4)
                .map(|bank| CrtChip {
                    load_address: 0x8000,
                    bank,
                    chip_type: 0,
                    data: make_ultimax_8k(0xE200, 0xE100 + bank * 0x10, 0xE300, 0xEA),
                })
                .collect(),
        );
        let f64_views = build_cartridge_views(&f64);
        assert_eq!(f64_views.len(), 4);
        for (idx, view) in f64_views.iter().enumerate() {
            assert_eq!(view.origin, 0xE000, "Formel 64 bank {idx} origin");
            assert_eq!(view.is_boot_view, idx == 2, "Formel 64 Bank 2 must boot");
            assert_eq!(view.detection.profile, ImportProfile::C64Ultimax);
        }

        // (b) Snapshot 64 (47): 4 KiB CHIP @ $E000 -> mirrored to 8 KiB, plus 8 KiB non-mirrored check
        let mut s64_4k = vec![0xEA; BANK_4K_LEN];
        s64_4k[0x0FFC..0x0FFE].copy_from_slice(&0xF123u16.to_le_bytes());
        let s64 = make_header(
            CrtMachine::C64,
            47,
            1,
            0,
            vec![CrtChip {
                load_address: 0xE000,
                bank: 0,
                chip_type: 0,
                data: s64_4k,
            }],
        );
        let s64_views = build_cartridge_views(&s64);
        assert_eq!(s64_views.len(), 1);
        assert_eq!(s64_views[0].origin, 0xE000);
        assert_eq!(s64_views[0].data.len(), BANK_8K_LEN);
        assert_eq!(s64_views[0].detection.profile, ImportProfile::C64Ultimax);
        assert_eq!(s64_views[0].detection.entry_point, Some(Addr(0xF123)));

        // Mirroring a 4 KiB Snapshot 64 chip tagged at $F000 must snap origin back to $E000 so
        // the 8 KiB mirrored image does not overflow $FFFF.
        let mut s64_f000_4k = vec![0xEA; BANK_4K_LEN];
        s64_f000_4k[0x0FFC..0x0FFE].copy_from_slice(&0xF123u16.to_le_bytes());
        let s64_f000 = make_header(
            CrtMachine::C64,
            47,
            1,
            0,
            vec![CrtChip {
                load_address: 0xF000,
                bank: 0,
                chip_type: 0,
                data: s64_f000_4k,
            }],
        );
        let s64_f000_views = build_cartridge_views(&s64_f000);
        assert_eq!(s64_f000_views.len(), 1);
        assert_eq!(s64_f000_views[0].origin, 0xE000);
        assert_eq!(s64_f000_views[0].data.len(), BANK_8K_LEN);
        assert_eq!(
            s64_f000_views[0].detection.profile,
            ImportProfile::C64Ultimax
        );
        assert_eq!(s64_f000_views[0].detection.entry_point, Some(Addr(0xF123)));

        let s64_8k = make_header(
            CrtMachine::C64,
            47,
            1,
            0,
            vec![CrtChip {
                load_address: 0xE000,
                bank: 0,
                chip_type: 0,
                data: make_ultimax_8k(0xE200, 0xE100, 0xE300, 0xEA),
            }],
        );
        let s64_8k_views = build_cartridge_views(&s64_8k);
        assert_eq!(s64_8k_views[0].data.len(), BANK_8K_LEN);

        // (c) Stardos (31) / MAX Basic (61) dual Bank 0 $8000+$E000
        for id in [31u16, 61] {
            let dual = make_header(
                CrtMachine::C64,
                id,
                1,
                0,
                vec![
                    CrtChip {
                        load_address: 0x8000,
                        bank: 0,
                        chip_type: 0,
                        data: vec![0x11; BANK_8K_LEN],
                    },
                    CrtChip {
                        load_address: 0xE000,
                        bank: 0,
                        chip_type: 0,
                        data: make_ultimax_8k(0xE200, 0xE100, 0xE300, 0xEA),
                    },
                ],
            );
            let views = build_cartridge_views(&dual);
            assert_eq!(views.len(), 2, "ID {id}");
            assert_eq!(views[0].origin, 0xE000);
            assert!(views[0].is_boot_view);
            assert_eq!(views[1].origin, 0x8000);
            assert!(!views[1].is_boot_view);
        }

        // (d) Partner 64 (78) / Profi-DOS (84) two Bank 0 8 KiB CHIPs both tagged $8000
        for id in [78u16, 84] {
            let roml_bytes = vec![0x44; BANK_8K_LEN];
            let romh_bytes = make_ultimax_8k(0xE200, 0xE150, 0xE300, 0x55);
            let cart = make_header(
                CrtMachine::C64,
                id,
                1,
                0,
                vec![
                    CrtChip {
                        load_address: 0x8000,
                        bank: 0,
                        chip_type: 0,
                        data: roml_bytes.clone(),
                    },
                    CrtChip {
                        load_address: 0x8000,
                        bank: 0,
                        chip_type: 0,
                        data: romh_bytes.clone(),
                    },
                ],
            );
            let views = build_cartridge_views(&cart);
            assert_eq!(views.len(), 2, "ID {id}");
            let romh_view = views
                .iter()
                .find(|v| v.origin == 0xE000)
                .expect("ROMH view at $E000");
            let roml_view = views
                .iter()
                .find(|v| v.origin == 0x8000)
                .expect("ROML view at $8000");
            assert!(romh_view.is_boot_view);
            assert_eq!(romh_view.data, romh_bytes);
            assert!(!roml_view.is_boot_view);
            assert_eq!(roml_view.data, roml_bytes);
        }
    }

    #[test]
    fn build_views_final_cartridge_plus_valid_and_short_bounds() {
        let mut eprom = vec![0xAA; FC_PLUS_EPROM_LEN];
        let expected_romh = make_ultimax_8k(0xE200, 0xE111, 0xE300, 0xBB);
        eprom[0x2000..0x4000].copy_from_slice(&expected_romh);
        let expected_16k = vec![0xCC; BANK_16K_LEN];
        eprom[0x4000..0x8000].copy_from_slice(&expected_16k);

        let fcp = make_header(
            CrtMachine::C64,
            29,
            1,
            0,
            vec![CrtChip {
                load_address: 0x0000,
                bank: 0,
                chip_type: 0,
                data: eprom,
            }],
        );
        let views = build_cartridge_views(&fcp);
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].origin, 0xE000);
        assert!(views[0].is_boot_view);
        assert_eq!(views[0].data, expected_romh);
        assert_eq!(views[0].detection.profile, ImportProfile::C64Ultimax);
        assert_eq!(views[0].detection.entry_point, Some(Addr(0xE111)));

        assert_eq!(views[1].origin, 0x8000);
        assert!(!views[1].is_boot_view);
        assert_eq!(views[1].data, expected_16k);

        // Truncated < 0x8000 CHIP fallback without panic
        let short_fcp = make_header(
            CrtMachine::C64,
            29,
            1,
            0,
            vec![CrtChip {
                load_address: 0x0000,
                bank: 0,
                chip_type: 0,
                data: vec![0xEE; BANK_16K_LEN],
            }],
        );
        let short_views = build_cartridge_views(&short_fcp);
        assert_eq!(short_views.len(), 1);
        assert_eq!(short_views[0].data.len(), BANK_16K_LEN);
        assert!(short_views[0].is_boot_view);
    }

    #[test]
    fn build_views_fun_play_unscrambles_de00_banks() {
        // Raw $DE00 bank values [0x39, 0x08, 0x00, 0x01] -> logical [15, 1, 0, 8]
        let fp = make_header(
            CrtMachine::C64,
            7,
            0,
            1,
            [0x39u16, 0x08, 0x00, 0x01]
                .into_iter()
                .map(|raw_bank| CrtChip {
                    load_address: 0x8000,
                    bank: raw_bank,
                    chip_type: 0,
                    data: vec![raw_bank as u8; BANK_8K_LEN],
                })
                .collect(),
        );
        let views = build_cartridge_views(&fp);
        let banks: Vec<u16> = views.iter().map(|v| v.bank).collect();
        assert_eq!(banks, vec![0, 1, 8, 15]);
        assert!(views[0].is_boot_view);
        assert_eq!(views[0].origin, 0x8000);
        assert_eq!(views[0].data[0], 0x00);
        assert!(!views[1].is_boot_view);
    }

    #[test]
    fn build_views_zaxxon_mirrors_4k_roml_and_merges_romh() {
        let mut roml_4k = vec![0u8; BANK_4K_LEN];
        for (idx, b) in roml_4k.iter_mut().enumerate() {
            *b = (idx & 0xFF) as u8;
        }
        let romh0 = vec![0xA0u8; BANK_8K_LEN];
        let romh1 = vec![0xB1u8; BANK_8K_LEN];

        let zaxxon = make_header(
            CrtMachine::C64,
            18,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: roml_4k.clone(),
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 0,
                    chip_type: 0,
                    data: romh0.clone(),
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 1,
                    chip_type: 0,
                    data: romh1.clone(),
                },
            ],
        );
        let views = build_cartridge_views(&zaxxon);
        assert_eq!(views.len(), 2);
        assert!(views[0].is_boot_view);
        assert!(!views[1].is_boot_view);
        assert_eq!(views[0].origin, 0x8000);
        assert_eq!(views[0].data.len(), BANK_16K_LEN);
        assert_eq!(&views[0].data[0x0000..0x1000], roml_4k.as_slice());
        assert_eq!(&views[0].data[0x1000..0x2000], roml_4k.as_slice());
        assert_eq!(&views[0].data[0x2000..0x4000], romh0.as_slice());
        assert_eq!(&views[1].data[0x2000..0x4000], romh1.as_slice());

        // Non-4K/8K ROML fallback does not panic
        let bad_zaxxon = make_header(
            CrtMachine::C64,
            18,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x77; 128],
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 0,
                    chip_type: 0,
                    data: romh0,
                },
            ],
        );
        let fallback_views = build_cartridge_views(&bad_zaxxon);
        assert_eq!(fallback_views.len(), 2);
        assert!(fallback_views[0].is_boot_view);
    }

    #[test]
    fn build_views_ocean_128k_256k_512k_modes() {
        // (a) 64 KiB (8x8K @ $8000, game=0) -> mirrored 16 KiB $8000-$BFFF
        let ocean_64k = make_header(
            CrtMachine::C64,
            5,
            0,
            0,
            (0..8)
                .map(|bank| CrtChip {
                    load_address: 0x8000,
                    bank,
                    chip_type: 0,
                    data: vec![bank as u8; BANK_8K_LEN],
                })
                .collect(),
        );
        let views_64k = build_cartridge_views(&ocean_64k);
        assert_eq!(views_64k.len(), 8);
        assert!(views_64k[0].is_boot_view);
        for v in &views_64k {
            assert_eq!(v.origin, 0x8000);
            assert_eq!(v.data.len(), BANK_16K_LEN);
            assert_eq!(&v.data[0..BANK_8K_LEN], &v.data[BANK_8K_LEN..BANK_16K_LEN]);
        }

        // (b) 256 KiB (32x8K: 0..15 @ $8000, 16..31 @ $A000, game=0) -> keeps 8 KiB origins
        let ocean_256k = make_header(
            CrtMachine::C64,
            5,
            0,
            0,
            (0..32)
                .map(|bank| CrtChip {
                    load_address: if bank < 16 { 0x8000 } else { 0xA000 },
                    bank,
                    chip_type: 0,
                    data: vec![bank as u8; BANK_8K_LEN],
                })
                .collect(),
        );
        let views_256k = build_cartridge_views(&ocean_256k);
        assert_eq!(views_256k.len(), 32);
        assert!(views_256k[0].is_boot_view);
        assert_eq!(views_256k[0].origin, 0x8000);
        assert_eq!(views_256k[0].data.len(), BANK_8K_LEN);
        assert_eq!(views_256k[16].origin, 0xA000);
        assert_eq!(views_256k[16].data.len(), BANK_8K_LEN);

        // (c) 512 KiB (64x8K @ $8000, game=1) -> keeps 8 KiB $8000 origins
        let ocean_512k = make_header(
            CrtMachine::C64,
            5,
            0,
            1,
            (0..64)
                .map(|bank| CrtChip {
                    load_address: 0x8000,
                    bank,
                    chip_type: 0,
                    data: vec![bank as u8; BANK_8K_LEN],
                })
                .collect(),
        );
        let views_512k = build_cartridge_views(&ocean_512k);
        assert_eq!(views_512k.len(), 64);
        assert!(views_512k[0].is_boot_view);
        assert_eq!(views_512k[0].origin, 0x8000);
        assert_eq!(views_512k[0].data.len(), BANK_8K_LEN);
    }

    #[test]
    fn build_views_disabled_passthrough_and_non_c64() {
        let cbm80_payload = make_cbm80_8k(0x8010, 0x8020, 0xEA);

        // (a) Expert Cartridge (6), Capture (34), and Magic Voice (49)
        for id in [6u16, 34, 49] {
            let cart = make_header(
                CrtMachine::C64,
                id,
                1,
                1,
                vec![CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: cbm80_payload.clone(),
                }],
            );
            let views = build_cartridge_views(&cart);
            assert_eq!(views.len(), 1);
            assert!(views[0].is_boot_view);
            assert_eq!(views[0].origin, 0x8000);
            assert_eq!(views[0].detection.profile, ImportProfile::Standard);
            assert_eq!(views[0].detection.entry_point, None);
            assert_eq!(
                views[0].detection.suggested_system,
                Some(System::C64),
                "passthrough ID {id} must suggest C64"
            );
            assert_eq!(
                views[0].detection.summary.as_deref(),
                Some("Passthrough/freezer cart (boots via NMI/switch, not reset)"),
                "passthrough ID {id} must attach Tier 2B explanation"
            );
        }

        // (b) C64 $8000 boot view lacking CBM80 attaches non-autostart hint while staying Standard
        let non_cbm80 = make_header(
            CrtMachine::C64,
            0,
            0,
            1,
            vec![CrtChip {
                load_address: 0x8000,
                bank: 0,
                chip_type: 0,
                data: vec![0xEA; BANK_8K_LEN],
            }],
        );
        let non_cbm80_views = build_cartridge_views(&non_cbm80);
        assert_eq!(non_cbm80_views.len(), 1);
        assert!(non_cbm80_views[0].is_boot_view);
        assert_eq!(
            non_cbm80_views[0].detection.profile,
            ImportProfile::Standard
        );
        assert_eq!(
            non_cbm80_views[0].detection.suggested_system,
            Some(System::C64)
        );
        assert_eq!(
            non_cbm80_views[0].detection.summary.as_deref(),
            Some("No CBM80 header at $8000 (manual SYS/non-autostart ROM)")
        );

        // (c) CrtMachine::Vic20 without A0CBM still populates suggested_system = Vic20
        let vic = make_header(
            CrtMachine::Vic20,
            0,
            0,
            0,
            vec![CrtChip {
                load_address: 0xA000,
                bank: 0,
                chip_type: 0,
                data: cbm80_payload.clone(),
            }],
        );
        let vic_views = build_cartridge_views(&vic);
        assert_eq!(vic_views.len(), 1);
        assert!(vic_views[0].is_boot_view);
        assert_eq!(vic_views[0].origin, 0xA000);
        assert_eq!(vic_views[0].detection.profile, ImportProfile::Standard);
        assert_eq!(vic_views[0].detection.suggested_system, Some(System::Vic20));

        // (d) CrtMachine::Cbm2 remains raw passthrough with suggested_system == None
        let cbm2 = make_header(
            CrtMachine::Cbm2,
            0,
            0,
            0,
            vec![CrtChip {
                load_address: 0x2000,
                bank: 0,
                chip_type: 0,
                data: cbm80_payload,
            }],
        );
        let cbm2_views = build_cartridge_views(&cbm2);
        assert_eq!(cbm2_views.len(), 1);
        assert!(cbm2_views[0].is_boot_view);
        assert_eq!(cbm2_views[0].origin, 0x2000);
        assert_eq!(cbm2_views[0].detection.profile, ImportProfile::Standard);
        assert_eq!(cbm2_views[0].detection.suggested_system, None);
    }

    #[test]
    fn build_views_vic20_disjoint_and_boot_selection() {
        // (a) Disjoint $6000 + $A000 (A0CBM): no zero-padding, $A000 boots, both suggest Vic20
        let disjoint = make_header(
            CrtMachine::Vic20,
            0,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x6000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0xAA; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 0,
                    chip_type: 0,
                    data: make_a0cbm_8k(0xA010, 0xA020, 0xEA),
                },
            ],
        );
        let views = build_cartridge_views(&disjoint);
        assert_eq!(views.len(), 2, "disjoint VIC-20 blocks must stay separate");
        assert_eq!(views[0].origin, 0x6000);
        assert_eq!(views[0].data.len(), BANK_8K_LEN);
        assert!(!views[0].is_boot_view);
        assert_eq!(views[0].detection.suggested_system, Some(System::Vic20));

        assert_eq!(views[1].origin, 0xA000);
        assert_eq!(views[1].data.len(), BANK_8K_LEN);
        assert!(views[1].is_boot_view);
        assert_eq!(views[1].detection.profile, ImportProfile::Vic20A0Cbm);
        assert_eq!(views[1].detection.entry_point, Some(Addr(0xA010)));
        assert_eq!(views[1].detection.suggested_system, Some(System::Vic20));

        for view in &views {
            assert!(
                view.label.chars().count() <= 32,
                "label '{}' exceeds 32 chars",
                view.label
            );
        }

        // (b) Companion fallback without A0CBM: $A000 still wins boot over $2000
        let companion = make_header(
            CrtMachine::Vic20,
            0,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x2000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x22; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0xA000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0xEA; BANK_8K_LEN],
                },
            ],
        );
        let comp_views = build_cartridge_views(&companion);
        assert_eq!(comp_views.len(), 2);
        assert!(!comp_views[0].is_boot_view);
        assert!(comp_views[1].is_boot_view);
        assert_eq!(comp_views[1].origin, 0xA000);
        assert_eq!(
            comp_views[1].detection.suggested_system,
            Some(System::Vic20)
        );

        // (c) Mega-Cart (1), UltiMem (4), Final Expansion (5) labels <= 32 chars
        for id in [1u16, 4, 5] {
            let multi = make_header(
                CrtMachine::Vic20,
                id,
                0,
                0,
                vec![
                    CrtChip {
                        load_address: 0x2000,
                        bank: 0,
                        chip_type: 0,
                        data: vec![0x11; BANK_8K_LEN],
                    },
                    CrtChip {
                        load_address: 0xA000,
                        bank: 1,
                        chip_type: 0,
                        data: make_a0cbm_8k(0xA010, 0xA020, 0xEA),
                    },
                ],
            );
            let mviews = build_cartridge_views(&multi);
            assert_eq!(mviews.len(), 2, "VIC-20 ID {id}");
            assert!(mviews[1].is_boot_view, "VIC-20 ID {id} A0CBM bank boots");
            for v in &mviews {
                assert!(v.label.chars().count() <= 32, "VIC-20 ID {id} label width");
                assert_eq!(v.detection.suggested_system, Some(System::Vic20));
            }
        }
    }

    #[test]
    fn build_views_vic20_mikro_assembler_remaps_bank_1() {
        let mut bank1_4k = vec![0xEA; BANK_4K_LEN];
        bank1_4k[0..2].copy_from_slice(&0xA010u16.to_le_bytes());
        bank1_4k[2..4].copy_from_slice(&0xA020u16.to_le_bytes());
        bank1_4k[4..9].copy_from_slice(b"\x41\x30\xC3\xC2\xCD");

        let mikro = make_header(
            CrtMachine::Vic20,
            8,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x6000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x11; BANK_4K_LEN],
                },
                CrtChip {
                    load_address: 0x6000,
                    bank: 1,
                    chip_type: 0,
                    data: bank1_4k,
                },
            ],
        );
        let views = build_cartridge_views(&mikro);
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].origin, 0x6000);
        assert!(!views[0].is_boot_view);
        assert_eq!(views[1].origin, 0xA000);
        assert!(views[1].is_boot_view);
        assert_eq!(views[1].detection.profile, ImportProfile::Vic20A0Cbm);
        assert_eq!(views[1].detection.suggested_system, Some(System::Vic20));
        for v in &views {
            assert!(v.label.chars().count() <= 32);
        }
    }

    #[test]
    fn build_views_c128_generic_32k_merge_8k_guard_and_comal80() {
        // (a) Generic ID 0: 16 KiB $8000 (CBM) + 16 KiB $C000 -> merged 32 KiB view
        let merged_32k = make_header(
            CrtMachine::C128,
            0,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: make_cbm_16k(0x800A, 0x01, 0xEA),
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x60; BANK_16K_LEN],
                },
            ],
        );
        let views_32k = build_cartridge_views(&merged_32k);
        assert_eq!(views_32k.len(), 1);
        assert_eq!(views_32k[0].label, "ROML+ROMH (32K Function ROM)");
        assert!(views_32k[0].label.chars().count() <= 32);
        assert_eq!(views_32k[0].origin, 0x8000);
        assert_eq!(views_32k[0].data.len(), BANK_32K_LEN);
        assert!(views_32k[0].is_boot_view);
        assert_eq!(
            views_32k[0].detection.profile,
            ImportProfile::C128FunctionRom
        );
        assert_eq!(views_32k[0].detection.suggested_system, Some(System::C128));

        // (b) 8 KiB contiguity guard: 8K $8000 + 8K $C000 must NOT merge
        let mut roml_8k = vec![0xEA; BANK_8K_LEN];
        roml_8k[0..10].copy_from_slice(&make_cbm_16k(0x800A, 0x01, 0xEA)[..10]);
        let split_8k = make_header(
            CrtMachine::C128,
            0,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: roml_8k,
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0xBB; BANK_8K_LEN],
                },
            ],
        );
        let views_8k = build_cartridge_views(&split_8k);
        assert_eq!(views_8k.len(), 2, "8K C128 chips must stay unmerged");
        assert_eq!(views_8k[0].origin, 0x8000);
        assert_eq!(views_8k[0].data.len(), BANK_8K_LEN);
        assert!(views_8k[0].is_boot_view);
        assert_eq!(views_8k[1].origin, 0xC000);
        assert_eq!(views_8k[1].data.len(), BANK_8K_LEN);
        assert_eq!(views_8k[1].detection.suggested_system, Some(System::C128));

        // (c) Comal 80 (C128, ID 3): multi-bank at $C000, never triggers C64Ultimax
        let mut comal_b0 = vec![0xEA; BANK_16K_LEN];
        comal_b0[0x3FFA..0x4000].copy_from_slice(&[0x00, 0xC1, 0x00, 0xC2, 0x00, 0xC3]);
        comal_b0[0..10].copy_from_slice(&make_cbm_16k(0xC010, 0x01, 0xEA)[..10]);
        let comal = make_header(
            CrtMachine::C128,
            3,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0xC000,
                    bank: 0,
                    chip_type: 0,
                    data: comal_b0,
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 1,
                    chip_type: 0,
                    data: vec![0x22; BANK_16K_LEN],
                },
            ],
        );
        let comal_views = build_cartridge_views(&comal);
        assert_eq!(comal_views.len(), 2);
        assert_eq!(comal_views[0].origin, 0xC000);
        assert!(comal_views[0].is_boot_view);
        assert_eq!(
            comal_views[0].detection.profile,
            ImportProfile::C128FunctionRom
        );
        assert_eq!(
            comal_views[0].detection.suggested_system,
            Some(System::C128)
        );
        assert!(!comal_views[1].is_boot_view);
        for v in &comal_views {
            assert!(v.label.chars().count() <= 32);
        }

        // (d) Magic Desk 128 (ID 4): multi-bank
        let md128 = make_header(
            CrtMachine::C128,
            4,
            0,
            0,
            (0..2)
                .map(|bank| CrtChip {
                    load_address: 0x8000,
                    bank,
                    chip_type: 0,
                    data: vec![0xEA; BANK_16K_LEN],
                })
                .collect(),
        );
        let md_views = build_cartridge_views(&md128);
        assert_eq!(md_views.len(), 2);
        assert!(md_views[0].is_boot_view);
        assert!(!md_views[1].is_boot_view);
        for v in &md_views {
            assert_eq!(v.detection.suggested_system, Some(System::C128));
            assert!(v.label.chars().count() <= 32);
        }
    }

    #[test]
    fn build_views_plus4_slots_merge_guard_multicart_magic_and_speedy() {
        // (a) Generic ID 0: C1 (bank 0) merges 16K+16K -> C1LO+C1HI (32K), C2 (bank 1) -> C2LO+C2HI (32K)
        let generic_c1_c2 = make_header(
            CrtMachine::Plus4,
            0,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: make_cbm_16k(0x800A, 0x02, 0xEA),
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x11; BANK_16K_LEN],
                },
                CrtChip {
                    load_address: 0x8000,
                    bank: 1,
                    chip_type: 0,
                    data: vec![0x22; BANK_16K_LEN],
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 1,
                    chip_type: 0,
                    data: vec![0x33; BANK_16K_LEN],
                },
            ],
        );
        let views = build_cartridge_views(&generic_c1_c2);
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].label, "C1LO+C1HI (32K)");
        assert_eq!(views[0].data.len(), BANK_32K_LEN);
        assert!(views[0].is_boot_view);
        assert_eq!(views[0].detection.profile, ImportProfile::Plus4Cartridge);
        assert_eq!(views[0].detection.suggested_system, Some(System::Plus4));
        assert_eq!(views[1].label, "C2LO+C2HI (32K)");
        assert_eq!(views[1].data.len(), BANK_32K_LEN);
        assert!(!views[1].is_boot_view);
        assert_eq!(views[1].detection.suggested_system, Some(System::Plus4));

        // (b) Generic ID 0 sub-sized 8K guard stays unmerged as C1LO / C1HI
        let sub_8k = make_header(
            CrtMachine::Plus4,
            0,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0xEA; BANK_8K_LEN],
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x60; BANK_8K_LEN],
                },
            ],
        );
        let sub_views = build_cartridge_views(&sub_8k);
        assert_eq!(sub_views.len(), 2);
        assert_eq!(sub_views[0].label, "C1LO");
        assert_eq!(sub_views[1].label, "C1HI");

        // (c) Plus4 Multi Cart (ID 2): 2 x 32 KiB merged banks
        let multi = make_header(
            CrtMachine::Plus4,
            2,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0xEA; BANK_16K_LEN],
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x11; BANK_16K_LEN],
                },
                CrtChip {
                    load_address: 0x8000,
                    bank: 1,
                    chip_type: 0,
                    data: vec![0x22; BANK_16K_LEN],
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 1,
                    chip_type: 0,
                    data: vec![0x33; BANK_16K_LEN],
                },
            ],
        );
        let multi_views = build_cartridge_views(&multi);
        assert_eq!(multi_views.len(), 2);
        assert_eq!(multi_views[0].label, "Bank (32K)");
        assert_eq!(multi_views[0].data.len(), BANK_32K_LEN);
        assert!(multi_views[0].is_boot_view);
        assert!(!multi_views[1].is_boot_view);

        // (d) c264 Magic Cart (ID 1) and Speedy (ID 4)
        let magic = make_header(
            CrtMachine::Plus4,
            1,
            0,
            0,
            (0..2)
                .map(|bank| CrtChip {
                    load_address: 0x8000,
                    bank,
                    chip_type: 0,
                    data: vec![0xEA; BANK_16K_LEN],
                })
                .collect(),
        );
        let magic_views = build_cartridge_views(&magic);
        assert_eq!(magic_views.len(), 2);
        assert!(magic_views[0].is_boot_view);
        assert_eq!(magic_views[0].label, "Magic Cart (Boot)");
        assert_eq!(magic_views[1].label, "Magic Cart");

        let speedy = make_header(
            CrtMachine::Plus4,
            4,
            0,
            0,
            vec![CrtChip {
                load_address: 0x8000,
                bank: 0,
                chip_type: 0,
                data: vec![0xEA; BANK_8K_LEN],
            }],
        );
        let speedy_views = build_cartridge_views(&speedy);
        assert_eq!(speedy_views.len(), 1);
        assert_eq!(speedy_views[0].label, "Speedy (8K)");
        assert_eq!(
            speedy_views[0].detection.suggested_system,
            Some(System::Plus4)
        );
    }

    #[test]
    fn parse_crt_or_prg_cartridge_accepts_vice_and_magic_prgs_and_rejects_invalid() {
        // (a) Standard VICE .crt fixture
        let frogger_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/6502/c64_frogger.crt");
        let frogger_bytes = fs::read(&frogger_path).expect("read c64_frogger.crt");
        match parse_crt_or_prg_cartridge(&frogger_bytes).expect("frogger VICE .crt must load") {
            CartridgeLoadSource::ViceCrt(header) => assert_eq!(header.machine, CrtMachine::C64),
            CartridgeLoadSource::PrgCartridge(_) => panic!("expected ViceCrt"),
        }

        // (b) Real PRG-headed VIC-20 Omega Race .crt fixture
        let omega_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/vic20_omega_race_cart_generic_a000.crt");
        let omega_bytes =
            fs::read(&omega_path).expect("read vic20_omega_race_cart_generic_a000.crt");
        match parse_crt_or_prg_cartridge(&omega_bytes).expect("Omega Race PRG .crt must load") {
            CartridgeLoadSource::PrgCartridge(view) => {
                assert_eq!(view.origin, 0xA000);
                assert!(view.is_boot_view);
                assert_eq!(view.data.len(), omega_bytes.len() - 2);
                assert_eq!(view.detection.profile, ImportProfile::Vic20A0Cbm);
                assert_eq!(view.detection.suggested_system, Some(System::Vic20));
                assert_eq!(view.detection.entry_point, Some(Addr(0xA009)));
            }
            CartridgeLoadSource::ViceCrt(_) => panic!("expected PrgCartridge"),
        }

        // (c) Synthetic PRG-headed magic carts at $8000 (CBM80), $A000 (A0CBM), $8000 (CBM), $C000 (CBM)
        let mut prg_cbm80 = vec![0x00, 0x80];
        prg_cbm80.extend_from_slice(&make_cbm80_8k(0x8010, 0x8020, 0xEA)[..16]);
        assert!(matches!(
            parse_crt_or_prg_cartridge(&prg_cbm80).expect("$8000 CBM80 PRG"),
            CartridgeLoadSource::PrgCartridge(v) if v.detection.profile == ImportProfile::C64GenericCbm80
        ));

        let mut prg_a0cbm = vec![0x00, 0xA0];
        prg_a0cbm.extend_from_slice(&make_a0cbm_8k(0xA010, 0xA020, 0xEA)[..16]);
        assert!(matches!(
            parse_crt_or_prg_cartridge(&prg_a0cbm).expect("$A000 A0CBM PRG"),
            CartridgeLoadSource::PrgCartridge(v) if v.detection.profile == ImportProfile::Vic20A0Cbm
        ));

        let mut prg_cbm_8000 = vec![0x00, 0x80];
        prg_cbm_8000.extend_from_slice(&make_cbm_16k(0x800A, 0x01, 0xEA)[..16]);
        assert!(matches!(
            parse_crt_or_prg_cartridge(&prg_cbm_8000).expect("$8000 CBM PRG"),
            CartridgeLoadSource::PrgCartridge(v) if v.detection.profile == ImportProfile::C128FunctionRom
        ));

        let mut prg_cbm_c000 = vec![0x00, 0xC0];
        prg_cbm_c000.extend_from_slice(&make_cbm_16k(0xC00A, 0x01, 0xEA)[..16]);
        assert!(matches!(
            parse_crt_or_prg_cartridge(&prg_cbm_c000).expect("$C000 CBM PRG"),
            CartridgeLoadSource::PrgCartridge(v) if v.origin == 0xC000 && v.detection.profile == ImportProfile::C128FunctionRom
        ));

        // (d) Rejections must preserve the original parse_crt_chips error verbatim
        let mut ultimax_prg = vec![0x00, 0xE0];
        ultimax_prg.extend_from_slice(&make_ultimax_8k(0xE200, 0xE100, 0xE300, 0xEA));
        let non_magic_8000 = vec![
            0x00, 0x80, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA,
        ];
        let basic_0801 = vec![
            0x01, 0x08, 0x0B, 0x08, 0x0A, 0x00, 0x9E, 0x32, 0x30, 0x36, 0x31,
        ];
        let short_10 = vec![0x00, 0x80, 0x10, 0x80, 0x20, 0x80, 0xC3, 0xC2, 0xCD, 0x38];
        let mut corrupt_vice = b"C64 CARTRIDGE   ".to_vec();
        corrupt_vice.resize(0x40, 0x00);

        for invalid in [
            Vec::new(),
            short_10,
            non_magic_8000,
            basic_0801,
            ultimax_prg,
            corrupt_vice,
        ] {
            let expected_err = parse_crt_chips(&invalid)
                .expect_err("invalid CRT must fail parse_crt_chips")
                .to_string();
            let actual_err = parse_crt_or_prg_cartridge(&invalid)
                .expect_err("invalid CRT must fail parse_crt_or_prg_cartridge")
                .to_string();
            assert_eq!(actual_err, expected_err);
        }
    }

    #[test]
    fn try_merge_8000_c000_16k_rejects_oversized_c000_chip() {
        let oversized_c000 = make_header(
            CrtMachine::C128,
            0,
            0,
            0,
            vec![
                CrtChip {
                    load_address: 0x8000,
                    bank: 0,
                    chip_type: 0,
                    data: make_cbm_16k(0x800A, 0x01, 0xEA),
                },
                CrtChip {
                    load_address: 0xC000,
                    bank: 0,
                    chip_type: 0,
                    data: vec![0x60; BANK_16K_LEN + 1],
                },
            ],
        );

        let views = build_cartridge_views(&oversized_c000);
        assert_eq!(
            views.len(),
            2,
            "oversized >16 KiB $C000 chip must not merge past $FFFF"
        );
        assert_eq!(views[0].origin, 0x8000);
        assert_eq!(views[0].data.len(), BANK_16K_LEN);
        assert_eq!(views[1].origin, 0xC000);
        assert_eq!(views[1].data.len(), BANK_16K_LEN + 1);
    }

    #[test]
    fn select_boot_view_prefers_boot_flag_and_falls_back_to_first() {
        assert_eq!(select_boot_view(&[]), None);

        let v0 = make_view(
            "Bank 0",
            0,
            0,
            0x8000,
            vec![0xEA; 16],
            false,
            &DetectionMode::None,
        );
        let v1 = make_view(
            "Bank 1 (Boot)",
            1,
            0,
            0xE000,
            vec![0xEA; 16],
            true,
            &DetectionMode::None,
        );

        let views = [v0.clone(), v1.clone()];
        let selected = select_boot_view(&views).expect("non-empty views");
        assert_eq!(selected.label, v1.label);
        assert_eq!(selected.bank, 1);

        let mut v1_no_boot = v1;
        v1_no_boot.is_boot_view = false;
        let views_no_boot = [v0.clone(), v1_no_boot];
        let fallback = select_boot_view(&views_no_boot).expect("non-empty views");
        assert_eq!(fallback.label, v0.label);
        assert_eq!(fallback.bank, 0);
    }
}
