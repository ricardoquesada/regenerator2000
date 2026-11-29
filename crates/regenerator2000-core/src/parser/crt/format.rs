//! Binary `.crt` container and `CHIP` packet parser.

use crate::parser::crt::registry;
use anyhow::{Result, anyhow};

/// Minimum `.crt` container header size in bytes (`0x40`).
const CRT_MIN_HEADER_LEN: usize = 0x40;

/// Legacy broken `.crt` header length field seen in some real-world images (`0x20`).
const CRT_BROKEN_HEADER_LEN: usize = 0x20;

/// `.crt` v1.0/v2.0 container magic signature for Commodore 64 (`"C64 CARTRIDGE   "`).
const CRT_SIG_C64: &[u8; 16] = b"C64 CARTRIDGE   ";

/// `.crt` v2.0 container magic signature for Commodore 128 (`"C128 CARTRIDGE  "`).
const CRT_SIG_C128: &[u8; 16] = b"C128 CARTRIDGE  ";

/// `.crt` v2.0 container magic signature for Commodore CBM-II (`"CBM2 CARTRIDGE  "`).
const CRT_SIG_CBM2: &[u8; 16] = b"CBM2 CARTRIDGE  ";

/// `.crt` v2.0 container magic signature for Commodore VIC-20 (`"VIC20 CARTRIDGE "`).
const CRT_SIG_VIC20: &[u8; 16] = b"VIC20 CARTRIDGE ";

/// `.crt` v2.0 container magic signature for Commodore Plus/4 (`"PLUS4 CARTRIDGE "`).
const CRT_SIG_PLUS4: &[u8; 16] = b"PLUS4 CARTRIDGE ";

/// `CHIP` packet magic header (`"CHIP"`).
const CHIP_SIGNATURE: &[u8; 4] = b"CHIP";

/// Minimum `CHIP` packet header size in bytes (`0x10`).
const CHIP_HEADER_LEN: usize = 0x10;

/// Target Commodore machine identified by the 16-byte `.crt` container signature.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CrtMachine {
    /// Commodore 64 (`"C64 CARTRIDGE   "`).
    #[default]
    C64,
    /// Commodore 128 (`"C128 CARTRIDGE  "`).
    C128,
    /// Commodore CBM-II (`"CBM2 CARTRIDGE  "`).
    Cbm2,
    /// Commodore VIC-20 (`"VIC20 CARTRIDGE "`).
    Vic20,
    /// Commodore Plus/4 (`"PLUS4 CARTRIDGE "`).
    Plus4,
}

impl CrtMachine {
    /// Identifies the target machine from a 16-byte `.crt` signature slice.
    #[must_use]
    pub fn from_signature(signature: &[u8]) -> Option<Self> {
        let sig: &[u8; 16] = signature.try_into().ok()?;
        match sig {
            CRT_SIG_C64 => Some(Self::C64),
            CRT_SIG_C128 => Some(Self::C128),
            CRT_SIG_CBM2 => Some(Self::Cbm2),
            CRT_SIG_VIC20 => Some(Self::Vic20),
            CRT_SIG_PLUS4 => Some(Self::Plus4),
            _ => None,
        }
    }

    /// Returns `true` when the `.crt` container targets the Commodore 64.
    #[must_use]
    pub const fn is_c64(self) -> bool {
        matches!(self, Self::C64)
    }
}

/// Single ROM or RAM bank (`CHIP` packet) inside a `.crt` cartridge image.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrtChip {
    /// 6502 start address where this bank maps into memory.
    pub load_address: u16,
    /// Cartridge bank index.
    pub bank: u16,
    /// Chip memory type (`0` = ROM, `1` = RAM, `2` = Flash ROM).
    pub chip_type: u16,
    /// Raw chip payload bytes for this bank.
    pub data: Vec<u8>,
}

/// Parsed `.crt` cartridge header and its `CHIP` banks.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrtHeader {
    /// Target machine parsed from the 16-byte `.crt` container signature.
    pub machine: CrtMachine,
    /// Cartridge format version (for example, `0x0100` for version 1.0, `0x0101` for 1.1).
    pub version: u16,
    /// Numeric VICE cartridge hardware ID (`0..=87` for C64).
    pub hardware_type: u16,
    /// Initial `EXROM` line state (`0` = active low, `1` = inactive high).
    pub exrom: u8,
    /// Initial `GAME` line state (`0` = active low, `1` = inactive high).
    pub game: u8,
    /// Cartridge hardware revision / subtype from header offset `$1A` (CRT v1.1+).
    pub subtype: u8,
    /// Cartridge title from the 32-byte header field.
    pub name: String,
    /// Ordered list of `CHIP` packets stored in the cartridge.
    pub chips: Vec<CrtChip>,
}

impl CrtHeader {
    /// Returns the human-readable cartridge hardware name for [`Self::hardware_type`].
    #[must_use]
    pub fn hardware_name(&self) -> String {
        registry::hardware_name(self.machine, self.hardware_type, self.subtype)
    }
}

/// Parses the header and `CHIP` packets from a `.crt` file byte slice.
///
/// Supports all 5 CRT v2.0 machine signatures and reads CRT v1.1+ `subtype` at offset `$1A`.
/// Tolerates real-world `.crt` files with `header_len == 0x20` only when a `"CHIP"` packet
/// starts immediately at offset `0x40`.
///
/// # Errors
///
/// Returns an error if `data` is shorter than 64 bytes, has an invalid signature,
/// contains a malformed or truncated `CHIP` packet, or contains no valid `CHIP` packets.
pub fn parse_crt_chips(data: &[u8]) -> Result<CrtHeader> {
    let short_err = || anyhow!("File too short to be a valid CRT file");
    if data.len() < CRT_MIN_HEADER_LEN {
        return Err(short_err());
    }

    let sig = data.get(0..16).ok_or_else(short_err)?;
    let Some(machine) = CrtMachine::from_signature(sig) else {
        return Err(anyhow!("Invalid CRT signature"));
    };

    let header_len_u32 = read_u32_be(data, 0x10).ok_or_else(short_err)?;
    let header_len =
        usize::try_from(header_len_u32).map_err(|_| anyhow!("Invalid CRT header length"))?;
    let version = read_u16_be(data, 0x14).ok_or_else(short_err)?;
    let hardware_type = read_u16_be(data, 0x16).ok_or_else(short_err)?;
    let exrom = *data.get(0x18).ok_or_else(short_err)?;
    let game = *data.get(0x19).ok_or_else(short_err)?;
    let subtype = *data.get(0x1A).ok_or_else(short_err)?;

    let name_bytes = data.get(0x20..0x40).ok_or_else(short_err)?;
    let name_slice = name_bytes.split(|&b| b == 0).next().unwrap_or(name_bytes);
    let name = String::from_utf8_lossy(name_slice).to_string();

    // Per VICE documentation, some broken CRT files encode header_len as 0x20 instead of 0x40.
    // Only tolerate 0x20 when a valid "CHIP" signature starts immediately at 0x40.
    let mut current_offset = if header_len == CRT_BROKEN_HEADER_LEN
        && data.get(CRT_MIN_HEADER_LEN..CRT_MIN_HEADER_LEN + 4) == Some(CHIP_SIGNATURE.as_slice())
    {
        CRT_MIN_HEADER_LEN
    } else {
        header_len
    };

    let mut chips = Vec::new();

    // Stop cleanly on trailing non-CHIP padding once at least one packet has been parsed;
    // if zero valid CHIP packets were found, the check after the loop returns an error.
    while current_offset < data.len() {
        let Some(rom_data_offset) = current_offset.checked_add(CHIP_HEADER_LEN) else {
            break;
        };
        if rom_data_offset > data.len() {
            break;
        }

        let Some(sig_end) = current_offset.checked_add(4) else {
            break;
        };
        if data.get(current_offset..sig_end) != Some(CHIP_SIGNATURE.as_slice()) {
            break;
        }

        let Some(packet_len_u32) = read_u32_be(data, current_offset + 4) else {
            break;
        };
        let Ok(packet_len) = usize::try_from(packet_len_u32) else {
            return Err(anyhow!(
                "Invalid CHIP packet length at offset {current_offset:x}"
            ));
        };

        if packet_len < CHIP_HEADER_LEN {
            return Err(anyhow!(
                "Invalid CHIP packet length at offset {current_offset:x}"
            ));
        }

        let Some(chip_type) = read_u16_be(data, current_offset + 0x08) else {
            break;
        };
        let Some(bank) = read_u16_be(data, current_offset + 0x0A) else {
            break;
        };
        let Some(load_address) = read_u16_be(data, current_offset + 0x0C) else {
            break;
        };
        let Some(rom_size_u16) = read_u16_be(data, current_offset + 0x0E) else {
            break;
        };
        let rom_size = usize::from(rom_size_u16);

        let Some(rom_end) = rom_data_offset.checked_add(rom_size) else {
            return Err(anyhow!(
                "CHIP packet data truncated at offset {current_offset:x}"
            ));
        };
        if rom_end > data.len() {
            return Err(anyhow!(
                "CHIP packet data truncated at offset {current_offset:x}"
            ));
        }

        let Some(required_packet_len) = CHIP_HEADER_LEN.checked_add(rom_size) else {
            return Err(anyhow!(
                "Invalid CHIP packet length at offset {current_offset:x}"
            ));
        };
        if packet_len < required_packet_len {
            return Err(anyhow!(
                "Invalid CHIP packet length at offset {current_offset:x}"
            ));
        }

        let Some(rom_slice) = data.get(rom_data_offset..rom_end) else {
            return Err(anyhow!(
                "CHIP packet data truncated at offset {current_offset:x}"
            ));
        };

        chips.push(CrtChip {
            load_address,
            bank,
            chip_type,
            data: rom_slice.to_vec(),
        });

        let Some(next_offset) = current_offset.checked_add(packet_len) else {
            break;
        };
        current_offset = next_offset;
    }

    if chips.is_empty() {
        return Err(anyhow!("No valid CHIP packets found"));
    }

    Ok(CrtHeader {
        machine,
        version,
        hardware_type,
        exrom,
        game,
        subtype,
        name,
        chips,
    })
}

/// Reads a big-endian `u16` at `offset`, returning `None` if out of bounds.
#[must_use]
fn read_u16_be(data: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = data.get(offset..end)?;
    let bytes: [u8; 2] = slice.try_into().ok()?;
    Some(u16::from_be_bytes(bytes))
}

/// Reads a big-endian `u32` at `offset`, returning `None` if out of bounds.
#[must_use]
fn read_u32_be(data: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = data.get(offset..end)?;
    let bytes: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn make_crt_header_for(sig: &[u8; 16], header_len: u32, version: u16, hw_type: u16) -> Vec<u8> {
        let mut data = vec![0u8; CRT_MIN_HEADER_LEN];
        data[0..16].copy_from_slice(sig);
        data[0x10..0x14].copy_from_slice(&header_len.to_be_bytes());
        data[0x14..0x16].copy_from_slice(&version.to_be_bytes());
        data[0x16..0x18].copy_from_slice(&hw_type.to_be_bytes());
        data
    }

    fn append_chip(data: &mut Vec<u8>, chip_type: u16, bank: u16, load_addr: u16, rom: &[u8]) {
        let packet_len = (CHIP_HEADER_LEN + rom.len()) as u32;
        data.extend_from_slice(CHIP_SIGNATURE);
        data.extend_from_slice(&packet_len.to_be_bytes());
        data.extend_from_slice(&chip_type.to_be_bytes());
        data.extend_from_slice(&bank.to_be_bytes());
        data.extend_from_slice(&load_addr.to_be_bytes());
        data.extend_from_slice(&(rom.len() as u16).to_be_bytes());
        data.extend_from_slice(rom);
    }

    #[test]
    fn parse_crt_v2_machine_signatures() {
        let cases = [
            (CRT_SIG_C64, CrtMachine::C64, "C64_TEST"),
            (CRT_SIG_C128, CrtMachine::C128, "C128_TEST"),
            (CRT_SIG_CBM2, CrtMachine::Cbm2, "CBM2_TEST"),
            (CRT_SIG_VIC20, CrtMachine::Vic20, "VIC20_TEST"),
            (CRT_SIG_PLUS4, CrtMachine::Plus4, "PLUS4_TEST"),
        ];

        for (sig, expected_machine, name) in cases {
            let mut data = make_crt_header_for(sig, 0x40, 0x0200, 0);
            data[0x20..0x20 + name.len()].copy_from_slice(name.as_bytes());
            append_chip(&mut data, 0, 0, 0x8000, &[0xEA; 16]);

            let header = parse_crt_chips(&data).expect("valid v2.0 machine signature must parse");
            assert_eq!(
                header.machine, expected_machine,
                "machine mismatch for {name}"
            );
            assert_eq!(header.version, 0x0200, "version mismatch for {name}");
            assert_eq!(header.name, name, "name mismatch for {name}");
            assert_eq!(header.chips.len(), 1, "chip count mismatch for {name}");
        }
    }

    #[test]
    fn parse_crt_v11_subtype_byte_0x1a() {
        let mut data = make_crt_header_for(CRT_SIG_C64, 0x40, 0x0101, 36);
        data[0x1A] = 1;
        append_chip(&mut data, 2, 0, 0x8000, &[0xEA; 16]);

        let header = parse_crt_chips(&data).expect("v1.1 CRT with subtype must parse");
        assert_eq!(header.version, 0x0101);
        assert_eq!(header.subtype, 1);
        assert_eq!(header.hardware_name(), "Nordic Replay");
    }

    #[test]
    fn parse_crt_tolerates_header_len_0x20_when_chip_at_0x40() {
        let mut data = make_crt_header_for(CRT_SIG_C64, 0x20, 0x0100, 0);
        let payload = [0x60u8; 32];
        append_chip(&mut data, 0, 0, 0x8000, &payload);

        let header = parse_crt_chips(&data)
            .expect("broken header_len=0x20 with CHIP at 0x40 should be tolerated");
        assert_eq!(header.chips.len(), 1);
        assert_eq!(header.chips[0].load_address, 0x8000);
        assert_eq!(header.chips[0].data, payload);
    }

    #[test]
    fn parse_crt_rejects_header_len_0x20_without_chip_at_0x40() {
        let mut data_garbage = make_crt_header_for(CRT_SIG_C64, 0x20, 0x0100, 0);
        data_garbage.extend_from_slice(&[0xFFu8; 0x40]);
        let err_garbage = parse_crt_chips(&data_garbage)
            .expect_err("header_len=0x20 with garbage at 0x40 must fail");
        assert!(
            err_garbage
                .to_string()
                .contains("No valid CHIP packets found"),
            "unexpected error: {err_garbage}"
        );

        for bad_len in [0x10u32, 0x00u32] {
            let mut data_bad = make_crt_header_for(CRT_SIG_C64, bad_len, 0x0100, 0);
            append_chip(&mut data_bad, 0, 0, 0x8000, &[0xEA; 16]);
            let err_bad = parse_crt_chips(&data_bad)
                .expect_err("arbitrary header_len < 0x40 other than 0x20 must fail");
            assert!(
                err_bad.to_string().contains("No valid CHIP packets found"),
                "bad_len={bad_len:#x}: unexpected error {err_bad}"
            );
        }
    }

    #[test]
    fn parse_crt_rejects_vic20_omega_race_prg_file() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/vic20_omega_race_cart_generic_a000.crt");
        let data = fs::read(&fixture).expect("read vic20_omega_race_cart_generic_a000.crt fixture");
        let err = parse_crt_chips(&data)
            .expect_err("PRG-headed VIC-20 ROM with .crt extension must fail CRT parsing");
        assert!(
            err.to_string().contains("Invalid CRT signature"),
            "unexpected error: {err}"
        );
    }
}
