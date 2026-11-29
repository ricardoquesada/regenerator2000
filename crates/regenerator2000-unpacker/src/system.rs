//! Target 8-bit Commodore hardware profile and memory-map definitions.
//!
//! [`TargetMachine`] is a small, `Copy`, `#[non_exhaustive]` enum that owns the memory-map
//! boundaries, BASIC/KERNAL ROM ranges, I/O windows, and IRQ defaults used by the 6502
//! emulation sandbox. Keeping it separate from UI or project-file string parsing avoids
//! heap allocations and ensures [`TargetMachine::Custom`] never compares equal to
//! [`TargetMachine::C64`].

use std::fmt::{self, Display};
use std::ops::RangeInclusive;

/// Default hardware IRQ vector location and handler entry point for a [`TargetMachine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub struct IrqVector {
    /// 16-bit RAM address holding the IRQ handler pointer.
    pub vector_addr: u16,
    /// Default ROM/RAM interrupt service routine address.
    pub handler_addr: u16,
}

/// Target 8-bit Commodore hardware profile used by the 6502 emulation unpacker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
#[must_use]
pub enum TargetMachine {
    /// Commodore 64 computer.
    #[default]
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
    /// Non-standard or custom 6502 machine architecture (uses generic `$0800` RAM defaults
    /// with `is_c64() == false`).
    Custom,
}

impl TargetMachine {
    /// Returns the canonical display name for this machine.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::C64 => "Commodore 64",
            Self::C128 => "Commodore 128",
            Self::Vic20 => "Commodore VIC-20",
            Self::Pet20 => "Commodore PET 2001",
            Self::Pet40 => "Commodore PET 4000",
            Self::Plus4 => "Commodore Plus4",
            Self::C16 => "Commodore 16",
            Self::C1541 => "Commodore 1541",
            Self::C1571 => "Commodore 1571",
            Self::C1581 => "Commodore 1581",
            Self::Custom => "Custom",
        }
    }

    /// Returns `true` if this machine is a Commodore 64.
    #[must_use]
    pub const fn is_c64(self) -> bool {
        matches!(self, Self::C64)
    }

    /// Returns the default user RAM start address for this machine.
    #[must_use]
    pub const fn ram_start(self) -> u16 {
        match self {
            Self::C1541 | Self::C1571 | Self::C1581 => 0x0000,
            Self::C128 => 0x1C00,
            Self::Vic20 | Self::Plus4 | Self::C16 => 0x1000,
            Self::Pet20 | Self::Pet40 => 0x0400,
            Self::C64 | Self::Custom => 0x0800,
        }
    }

    /// Returns the default BASIC program start address for this machine.
    #[must_use]
    pub const fn default_basic_start(self) -> u16 {
        match self {
            Self::C1541 | Self::C1571 | Self::C1581 => 0x0000,
            Self::C128 => 0x1C01,
            Self::Vic20 | Self::Plus4 | Self::C16 => 0x1001,
            Self::Pet20 | Self::Pet40 => 0x0401,
            Self::C64 | Self::Custom => 0x0801,
        }
    }

    /// Returns the default screen RAM address range if this machine defines one.
    #[must_use]
    pub const fn screen_ram(self) -> Option<RangeInclusive<u16>> {
        match self {
            Self::C64 | Self::C128 => Some(0x0400..=0x07E7),
            Self::Vic20 => Some(0x1E00..=0x1FFF),
            Self::Plus4 | Self::C16 => Some(0x0C00..=0x0FE7),
            Self::Pet20 | Self::Pet40 => Some(0x8000..=0x87CF),
            Self::C1541 | Self::C1571 | Self::C1581 | Self::Custom => None,
        }
    }

    /// Returns the default hardware [`IrqVector`] for this machine, if defined.
    #[must_use]
    pub const fn default_irq(self) -> Option<IrqVector> {
        match self {
            Self::C64 => Some(IrqVector {
                vector_addr: 0x0314,
                handler_addr: 0xEA31,
            }),
            Self::C128
            | Self::Vic20
            | Self::Pet20
            | Self::Pet40
            | Self::Plus4
            | Self::C16
            | Self::C1541
            | Self::C1571
            | Self::C1581
            | Self::Custom => None,
        }
    }

    /// Returns the upper scan boundary addresses for output range detection on this machine.
    #[must_use]
    pub const fn memory_boundaries(self) -> &'static [usize] {
        match self {
            Self::C128 => &[0x3FFF, 0xBFFF, 0xFFEF],
            Self::Vic20 => &[0x1FFF, 0x7FFF, 0xFFEF],
            Self::C64
            | Self::Pet20
            | Self::Pet40
            | Self::Plus4
            | Self::C16
            | Self::C1541
            | Self::C1571
            | Self::C1581
            | Self::Custom => &[0x9FFF, 0xCFFF, 0xFFEF],
        }
    }

    /// Returns the hardware I/O address range if this machine defines one.
    #[must_use]
    pub const fn io_range(self) -> Option<RangeInclusive<u16>> {
        match self {
            Self::C64 | Self::C128 => Some(0xD000..=0xDFFF),
            Self::Vic20 => Some(0x9000..=0x97FF),
            Self::Plus4 | Self::C16 => Some(0xFF00..=0xFF3F),
            Self::Pet20 | Self::Pet40 => Some(0xE800..=0xE8FF),
            Self::C1541 | Self::C1571 | Self::C1581 | Self::Custom => None,
        }
    }

    /// Returns `true` if `addr` is in the hardware I/O address range for this machine.
    #[must_use]
    pub fn is_in_io(self, addr: u16) -> bool {
        self.io_range().is_some_and(|range| range.contains(&addr))
    }

    /// Returns `true` if `addr` is in the BASIC ROM address range for this machine.
    #[must_use]
    pub fn is_in_basic_rom(self, addr: u16) -> bool {
        match self {
            Self::C64 => (0xA000..=0xBFFF).contains(&addr),
            Self::C128 => (0x4000..=0x7FFF).contains(&addr),
            Self::Vic20 | Self::Pet20 | Self::Pet40 => (0xC000..=0xDFFF).contains(&addr),
            Self::Plus4 | Self::C16 => (0x8000..=0xBFFF).contains(&addr),
            Self::C1541 | Self::C1571 | Self::C1581 | Self::Custom => false,
        }
    }

    /// Returns `true` if `addr` is in the Kernal ROM address range for this machine.
    #[must_use]
    pub const fn is_in_kernal_rom(self, addr: u16) -> bool {
        match self {
            // Preserves historical Kernal ROM ceiling parity with `TargetSystem` for PET and `Custom`.
            Self::C64
            | Self::Vic20
            | Self::Plus4
            | Self::C16
            | Self::Pet20
            | Self::Pet40
            | Self::Custom => addr >= 0xE000,
            Self::C128 | Self::C1541 | Self::C1571 | Self::C1581 => addr >= 0xC000,
        }
    }

    /// Returns `true` if `addr` is the main BASIC interpreter entry point for this machine.
    #[must_use]
    pub const fn is_basic_exec_entry(self, addr: u16) -> bool {
        match self {
            Self::C64 => addr == 0xA7AE,
            Self::C128
            | Self::Vic20
            | Self::Pet20
            | Self::Pet40
            | Self::Plus4
            | Self::C16
            | Self::C1541
            | Self::C1571
            | Self::C1581
            | Self::Custom => false,
        }
    }

    /// Returns `true` if this machine uses tokenized Commodore BASIC lines.
    #[must_use]
    pub const fn is_commodore_basic(self) -> bool {
        matches!(
            self,
            Self::C64
                | Self::C128
                | Self::Vic20
                | Self::Pet20
                | Self::Pet40
                | Self::Plus4
                | Self::C16
        )
    }

    /// Returns the upper RAM limit (`$FFEF`) below the hardware vectors (`$FFF8..=$FFFF`).
    #[must_use]
    pub const fn ram_ceiling(self) -> u16 {
        0xFFEF
    }
}

impl Display for TargetMachine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Returns the default [`TargetMachine`] for unpacking when none is specified.
// `#[must_use]` is intentionally omitted because `TargetMachine` itself is `#[must_use]`
// (avoids `clippy::double_must_use`).
pub const fn default_machine() -> TargetMachine {
    TargetMachine::C64
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_MACHINES: [TargetMachine; 11] = [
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

    #[test]
    fn defaults_and_equality() {
        assert_eq!(TargetMachine::default(), TargetMachine::C64);
        assert_eq!(default_machine(), TargetMachine::C64);
        assert_ne!(TargetMachine::Custom, TargetMachine::C64);
    }

    #[test]
    fn display_and_as_str_cover_all_variants() {
        let expected = [
            (TargetMachine::C64, "Commodore 64"),
            (TargetMachine::C128, "Commodore 128"),
            (TargetMachine::Vic20, "Commodore VIC-20"),
            (TargetMachine::Pet20, "Commodore PET 2001"),
            (TargetMachine::Pet40, "Commodore PET 4000"),
            (TargetMachine::Plus4, "Commodore Plus4"),
            (TargetMachine::C16, "Commodore 16"),
            (TargetMachine::C1541, "Commodore 1541"),
            (TargetMachine::C1571, "Commodore 1571"),
            (TargetMachine::C1581, "Commodore 1581"),
            (TargetMachine::Custom, "Custom"),
        ];

        for (machine, name) in expected {
            assert_eq!(machine.as_str(), name, "as_str mismatch for {machine}");
            assert_eq!(machine.to_string(), name, "Display mismatch for {machine}");
        }
    }

    #[test]
    fn hardware_specs_across_all_11_variants() {
        for machine in ALL_MACHINES {
            assert_eq!(
                machine.is_c64(),
                matches!(machine, TargetMachine::C64),
                "{machine}"
            );
            assert_eq!(machine.ram_ceiling(), 0xFFEF, "{machine}");
            assert_eq!(
                machine.is_basic_exec_entry(0xA7AE),
                matches!(machine, TargetMachine::C64),
                "{machine} $A7AE"
            );
            assert!(!machine.is_basic_exec_entry(0xA7AF), "{machine} $A7AF");
        }

        // RAM start & BASIC start
        let expected_starts = [
            (TargetMachine::C64, 0x0800, 0x0801),
            (TargetMachine::C128, 0x1C00, 0x1C01),
            (TargetMachine::Vic20, 0x1000, 0x1001),
            (TargetMachine::Pet20, 0x0400, 0x0401),
            (TargetMachine::Pet40, 0x0400, 0x0401),
            (TargetMachine::Plus4, 0x1000, 0x1001),
            (TargetMachine::C16, 0x1000, 0x1001),
            (TargetMachine::C1541, 0x0000, 0x0000),
            (TargetMachine::C1571, 0x0000, 0x0000),
            (TargetMachine::C1581, 0x0000, 0x0000),
            (TargetMachine::Custom, 0x0800, 0x0801),
        ];
        for (machine, ram, basic) in expected_starts {
            assert_eq!(machine.ram_start(), ram, "ram_start for {machine}");
            assert_eq!(
                machine.default_basic_start(),
                basic,
                "default_basic_start for {machine}"
            );
        }

        // Screen RAM
        assert_eq!(TargetMachine::C64.screen_ram(), Some(0x0400..=0x07E7));
        assert_eq!(TargetMachine::C128.screen_ram(), Some(0x0400..=0x07E7));
        assert_eq!(TargetMachine::Vic20.screen_ram(), Some(0x1E00..=0x1FFF));
        assert_eq!(TargetMachine::Plus4.screen_ram(), Some(0x0C00..=0x0FE7));
        assert_eq!(TargetMachine::C16.screen_ram(), Some(0x0C00..=0x0FE7));
        assert_eq!(TargetMachine::Pet20.screen_ram(), Some(0x8000..=0x87CF));
        assert_eq!(TargetMachine::Pet40.screen_ram(), Some(0x8000..=0x87CF));
        for no_screen in [
            TargetMachine::C1541,
            TargetMachine::C1571,
            TargetMachine::C1581,
            TargetMachine::Custom,
        ] {
            assert_eq!(no_screen.screen_ram(), None, "screen_ram for {no_screen}");
        }

        // Default IRQ
        assert_eq!(
            TargetMachine::C64.default_irq(),
            Some(IrqVector {
                vector_addr: 0x0314,
                handler_addr: 0xEA31,
            })
        );
        for machine in ALL_MACHINES {
            if !machine.is_c64() {
                assert_eq!(machine.default_irq(), None, "default_irq for {machine}");
            }
        }

        // Memory boundaries
        assert_eq!(
            TargetMachine::C128.memory_boundaries(),
            &[0x3FFF, 0xBFFF, 0xFFEF]
        );
        assert_eq!(
            TargetMachine::Vic20.memory_boundaries(),
            &[0x1FFF, 0x7FFF, 0xFFEF]
        );
        for machine in ALL_MACHINES {
            if machine != TargetMachine::C128 && machine != TargetMachine::Vic20 {
                assert_eq!(
                    machine.memory_boundaries(),
                    &[0x9FFF, 0xCFFF, 0xFFEF],
                    "memory_boundaries for {machine}"
                );
            }
        }
    }

    #[test]
    fn io_basic_and_kernal_rom_ranges_across_all_variants() {
        // I/O ranges and edge boundaries
        let expected_io = [
            (TargetMachine::C64, Some(0xD000..=0xDFFF)),
            (TargetMachine::C128, Some(0xD000..=0xDFFF)),
            (TargetMachine::Vic20, Some(0x9000..=0x97FF)),
            (TargetMachine::Plus4, Some(0xFF00..=0xFF3F)),
            (TargetMachine::C16, Some(0xFF00..=0xFF3F)),
            (TargetMachine::Pet20, Some(0xE800..=0xE8FF)),
            (TargetMachine::Pet40, Some(0xE800..=0xE8FF)),
            (TargetMachine::C1541, None),
            (TargetMachine::C1571, None),
            (TargetMachine::C1581, None),
            (TargetMachine::Custom, None),
        ];
        for (machine, range) in expected_io {
            assert_eq!(machine.io_range(), range, "io_range for {machine}");
            if let Some(r) = range {
                let start = *r.start();
                let end = *r.end();
                assert!(machine.is_in_io(start), "{machine} io start");
                assert!(machine.is_in_io(end), "{machine} io end");
                assert!(!machine.is_in_io(start - 1), "{machine} io start-1");
                assert!(!machine.is_in_io(end + 1), "{machine} io end+1");
            } else {
                assert!(!machine.is_in_io(0xD000), "{machine} has no io");
            }
        }

        // BASIC ROM ranges
        assert!(TargetMachine::C64.is_in_basic_rom(0xA000));
        assert!(TargetMachine::C64.is_in_basic_rom(0xBFFF));
        assert!(!TargetMachine::C64.is_in_basic_rom(0x9FFF));
        assert!(!TargetMachine::C64.is_in_basic_rom(0xC000));

        assert!(TargetMachine::C128.is_in_basic_rom(0x4000));
        assert!(TargetMachine::C128.is_in_basic_rom(0x7FFF));
        assert!(!TargetMachine::C128.is_in_basic_rom(0x3FFF));
        assert!(!TargetMachine::C128.is_in_basic_rom(0x8000));

        for m in [
            TargetMachine::Vic20,
            TargetMachine::Pet20,
            TargetMachine::Pet40,
        ] {
            assert!(m.is_in_basic_rom(0xC000), "{m} $C000");
            assert!(m.is_in_basic_rom(0xDFFF), "{m} $DFFF");
            assert!(!m.is_in_basic_rom(0xBFFF), "{m} $BFFF");
            assert!(!m.is_in_basic_rom(0xE000), "{m} $E000");
        }

        for m in [TargetMachine::Plus4, TargetMachine::C16] {
            assert!(m.is_in_basic_rom(0x8000), "{m} $8000");
            assert!(m.is_in_basic_rom(0xBFFF), "{m} $BFFF");
            assert!(!m.is_in_basic_rom(0x7FFF), "{m} $7FFF");
            assert!(!m.is_in_basic_rom(0xC000), "{m} $C000");
        }

        for m in [
            TargetMachine::C1541,
            TargetMachine::C1571,
            TargetMachine::C1581,
            TargetMachine::Custom,
        ] {
            assert!(!m.is_commodore_basic(), "{m} is_commodore_basic");
            assert!(!m.is_in_basic_rom(0xA000), "{m} $A000");
            assert!(!m.is_in_basic_rom(0xC000), "{m} $C000");
        }

        for m in [
            TargetMachine::C64,
            TargetMachine::C128,
            TargetMachine::Vic20,
            TargetMachine::Pet20,
            TargetMachine::Pet40,
            TargetMachine::Plus4,
            TargetMachine::C16,
        ] {
            assert!(m.is_commodore_basic(), "{m} is_commodore_basic");
        }

        // Kernal ROM ranges (preserving Pet20, Pet40, Custom >= 0xE000 parity)
        for m in [
            TargetMachine::C128,
            TargetMachine::C1541,
            TargetMachine::C1571,
            TargetMachine::C1581,
        ] {
            assert!(!m.is_in_kernal_rom(0xBFFF), "{m} 0xBFFF");
            assert!(m.is_in_kernal_rom(0xC000), "{m} 0xC000");
        }
        for m in [
            TargetMachine::C64,
            TargetMachine::Vic20,
            TargetMachine::Plus4,
            TargetMachine::C16,
            TargetMachine::Pet20,
            TargetMachine::Pet40,
            TargetMachine::Custom,
        ] {
            assert!(!m.is_in_kernal_rom(0xDFFF), "{m} 0xDFFF");
            assert!(m.is_in_kernal_rom(0xE000), "{m} 0xE000");
        }
    }
}
