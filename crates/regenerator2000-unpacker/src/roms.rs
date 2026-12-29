//! Embedded Commodore 64 system ROM images.
//!
//! When the `embedded-roms` feature is enabled (default), this module embeds
//! `C64_BASIC_ROM`, `C64_KERNAL_ROM`, and `C64_CHAR_ROM` directly in the binary.
//! When `embedded-roms` is disabled, [`default_basic_rom`], [`default_kernal_rom`],
//! and [`default_char_rom`] still compile and return `None` so callers can avoid
//! sprinkling `#[cfg(feature = "embedded-roms")]` gates. Each lookup returns a static
//! byte slice (`&'static [u8]`) for zero-copy `Cow::Borrowed` injection.
//!
//! # ROM Provenance & Licensing
//!
//! The bundled binaries (`basic-901226-01.bin`, `kernal-901227-03.bin`, and
//! `characters-901225-01.bin`) are original Commodore 64 system ROM images
//! (copyright Commodore Business Machines / Microsoft for BASIC). They are **not**
//! covered by this crate's MIT or Apache-2.0 source code license. Disable the
//! default `embedded-roms` feature (`default-features = false`) and supply your own
//! ROM slices via [`crate::UnpackConfig`] if you need a strictly MIT/Apache-2.0 build.

use crate::system::TargetMachine;

/// Default 8 KB Commodore 64 BASIC V2 ROM image (`$A000`–`$BFFF`).
#[cfg(feature = "embedded-roms")]
pub static C64_BASIC_ROM: &[u8] = include_bytes!("../assets/roms/c64/basic-901226-01.bin");

/// Default 8 KB Commodore 64 KERNAL ROM image (`$E000`–`$FFFF`).
#[cfg(feature = "embedded-roms")]
pub static C64_KERNAL_ROM: &[u8] = include_bytes!("../assets/roms/c64/kernal-901227-03.bin");

/// Default 4 KB Commodore 64 Character Generator ROM image (`$D000`–`$DFFF`).
#[cfg(feature = "embedded-roms")]
pub static C64_CHAR_ROM: &[u8] = include_bytes!("../assets/roms/c64/characters-901225-01.bin");

/// Returns the default BASIC ROM image for `machine`, if available.
///
/// Returns `Some(C64_BASIC_ROM)` when `machine` is [`TargetMachine::C64`] and the
/// `embedded-roms` feature is enabled, or `None` otherwise.
#[must_use]
pub fn default_basic_rom(machine: TargetMachine) -> Option<&'static [u8]> {
    #[cfg(feature = "embedded-roms")]
    {
        machine.is_c64().then_some(C64_BASIC_ROM)
    }
    #[cfg(not(feature = "embedded-roms"))]
    {
        let _ = machine;
        None
    }
}

/// Returns the default KERNAL ROM image for `machine`, if available.
///
/// Returns `Some(C64_KERNAL_ROM)` when `machine` is [`TargetMachine::C64`] and the
/// `embedded-roms` feature is enabled, or `None` otherwise.
#[must_use]
pub fn default_kernal_rom(machine: TargetMachine) -> Option<&'static [u8]> {
    #[cfg(feature = "embedded-roms")]
    {
        machine.is_c64().then_some(C64_KERNAL_ROM)
    }
    #[cfg(not(feature = "embedded-roms"))]
    {
        let _ = machine;
        None
    }
}

/// Returns the default Character Generator ROM image for `machine`, if available.
///
/// Returns `Some(C64_CHAR_ROM)` when `machine` is [`TargetMachine::C64`] and the
/// `embedded-roms` feature is enabled, or `None` otherwise.
#[must_use]
pub fn default_char_rom(machine: TargetMachine) -> Option<&'static [u8]> {
    #[cfg(feature = "embedded-roms")]
    {
        machine.is_c64().then_some(C64_CHAR_ROM)
    }
    #[cfg(not(feature = "embedded-roms"))]
    {
        let _ = machine;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "embedded-roms")]
    use std::ptr;

    #[cfg(feature = "embedded-roms")]
    #[test]
    fn embedded_c64_roms_have_expected_sizes_and_zero_copy_borrows() {
        assert_eq!(C64_BASIC_ROM.len(), 8192);
        assert_eq!(C64_KERNAL_ROM.len(), 8192);
        assert_eq!(C64_CHAR_ROM.len(), 4096);

        let basic = default_basic_rom(TargetMachine::C64).expect("C64 BASIC ROM must exist");
        let kernal = default_kernal_rom(TargetMachine::C64).expect("C64 KERNAL ROM must exist");
        let char_rom = default_char_rom(TargetMachine::C64).expect("C64 CHAR ROM must exist");

        assert!(ptr::eq(basic, C64_BASIC_ROM));
        assert!(ptr::eq(kernal, C64_KERNAL_ROM));
        assert!(ptr::eq(char_rom, C64_CHAR_ROM));

        let non_c64 = [
            TargetMachine::C128,
            TargetMachine::Vic20,
            TargetMachine::Pet20,
            TargetMachine::Pet40,
            TargetMachine::Plus4,
            TargetMachine::C16,
            TargetMachine::C1541,
            TargetMachine::C1571,
            TargetMachine::C1581,
            TargetMachine::Custom,
        ];
        for machine in non_c64 {
            assert!(
                default_basic_rom(machine).is_none(),
                "{machine} should not have default BASIC ROM"
            );
            assert!(
                default_kernal_rom(machine).is_none(),
                "{machine} should not have default KERNAL ROM"
            );
            assert!(
                default_char_rom(machine).is_none(),
                "{machine} should not have default CHAR ROM"
            );
        }
    }

    #[cfg(not(feature = "embedded-roms"))]
    #[test]
    fn default_roms_return_none_without_embedded_roms_feature() {
        let all = [
            TargetMachine::C64,
            TargetMachine::C128,
            TargetMachine::Vic20,
            TargetMachine::Pet20,
            TargetMachine::Pet40,
            TargetMachine::Plus4,
            TargetMachine::C16,
            TargetMachine::C1541,
            TargetMachine::C1571,
            TargetMachine::C1581,
            TargetMachine::Custom,
        ];
        for machine in all {
            assert!(
                default_basic_rom(machine).is_none(),
                "{machine} should return None without embedded-roms"
            );
            assert!(
                default_kernal_rom(machine).is_none(),
                "{machine} should return None without embedded-roms"
            );
            assert!(
                default_char_rom(machine).is_none(),
                "{machine} should return None without embedded-roms"
            );
        }
    }
}
