//! Commodore BASIC V2 tokenized stub parser utilities.
//!
//! Delegates to [`regenerator2000_unpacker::basic::find_sys_address`] after converting
//! [`System`] to [`TargetMachine`].

use crate::state::types::{System, TargetMachine};
use regenerator2000_unpacker::basic;

/// Parses a Commodore BASIC `SYS` line from `mem` to find the machine-code entry point.
///
/// Supports:
///
/// - Simple targets: `SYS 2061`
/// - Spaces and parentheses: `SYS (2061)` or `SYS  2061`
/// - Tokenized arithmetic: `SYS 2048+16`, `SYS 2048 + 16`, `SYS (2048)+(16)`
/// - Multi-line BASIC headers via the 2-byte next-line pointer chain
///
/// # System Scope
///
/// This parser targets Commodore 8-bit BASIC V2 tokenized stubs (C64, C128, VIC-20, PET, Plus/4).
/// Non-Commodore systems use different token layouts or entry keywords.
/// If `system` is present and does not use Commodore BASIC, this function returns `None`.
#[must_use]
pub fn find_sys_address(
    mem: &[u8],
    start_offset: usize,
    load_origin: Option<u16>,
    system: Option<&System>,
) -> Option<u16> {
    basic::find_sys_address(
        mem,
        start_offset,
        load_origin,
        system.map(TargetMachine::from),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_find_sys_address_delegates_with_system_mapping() {
        // 10 SYS 2061
        let mem = [
            0x0B, 0x08, 0x0A, 0x00, 0x9E, b' ', b'2', b'0', b'6', b'1', 0x00, 0x00, 0x00,
        ];
        assert_eq!(find_sys_address(&mem, 0, None, None), Some(2061));
        assert_eq!(find_sys_address(&mem, 0, Some(0x0801), None), Some(2061));
        assert_eq!(
            find_sys_address(&mem, 0, None, Some(&System::C64)),
            Some(2061)
        );

        let atari = System::new("Atari 8-bit");
        let custom_c64 = System::Custom("Commodore 64".into());
        assert_eq!(find_sys_address(&mem, 0, None, Some(&atari)), None);
        assert_eq!(find_sys_address(&mem, 0, None, Some(&System::C1541)), None);
        assert_eq!(find_sys_address(&mem, 0, None, Some(&custom_c64)), None);
    }
}
