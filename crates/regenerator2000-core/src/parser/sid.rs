//! Commodore 64 `.sid` (`PSID` / `RSID` v1–v4) music file parser.
//!
//! Parses standard HVSC `PSID` and `RSID` headers, extracts metadata (title, author, release info,
//! song counts, clock standard, SID chip models, and secondary/tertiary SID base addresses),
//! resolves the effective C64 load address (`loadAddress == 0` reads the little-endian 2-byte PRG
//! header from the payload), and exposes the raw C64 music payload for disassembly.

use crate::state::Addr;
use anyhow::{Result, bail};
use std::fmt::{self, Display, Write as _};

/// Minimum header byte length for PSID v1 (`$76` = 118 bytes).
const PSID_V1_HEADER_SIZE: usize = 0x76;

/// Minimum header byte length for PSID/RSID v2–v4 (`$7C` = 124 bytes).
const PSID_V2_HEADER_SIZE: usize = 0x7C;

/// Container flavor declared by the 4-byte `.sid` magic header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidFormat {
    /// Standard `PlaySID` / HVSC `PSID` format.
    Psid,
    /// Real C64 environment `RSID` format.
    Rsid,
}

impl Display for SidFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Psid => f.write_str("PSID"),
            Self::Rsid => f.write_str("RSID"),
        }
    }
}

/// Target video/clock standard declared in `PSID`/`RSID` v2+ flags (bits 2..=3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidClock {
    /// Unspecified clock standard (`00`).
    Unknown,
    /// PAL 50 Hz (`01`).
    Pal,
    /// NTSC 60 Hz (`10`).
    Ntsc,
    /// Compatible with both PAL and NTSC (`11`).
    PalAndNtsc,
}

impl SidClock {
    #[must_use]
    const fn from_bits(bits: u16) -> Self {
        match bits & 0b11 {
            0b01 => Self::Pal,
            0b10 => Self::Ntsc,
            0b11 => Self::PalAndNtsc,
            _ => Self::Unknown,
        }
    }
}

impl Display for SidClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("Unknown"),
            Self::Pal => f.write_str("PAL"),
            Self::Ntsc => f.write_str("NTSC"),
            Self::PalAndNtsc => f.write_str("PAL/NTSC"),
        }
    }
}

/// Target SID chip model declared in `PSID`/`RSID` v2+ flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidModel {
    /// Unspecified SID chip model (`00`).
    Unknown,
    /// MOS 6581 (`01`).
    Mos6581,
    /// MOS 8580 (`10`).
    Mos8580,
    /// Compatible with both MOS 6581 and MOS 8580 (`11`).
    Both,
}

impl SidModel {
    #[must_use]
    const fn from_bits(bits: u16) -> Self {
        match bits & 0b11 {
            0b01 => Self::Mos6581,
            0b10 => Self::Mos8580,
            0b11 => Self::Both,
            _ => Self::Unknown,
        }
    }
}

impl Display for SidModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("Unknown"),
            Self::Mos6581 => f.write_str("MOS 6581"),
            Self::Mos8580 => f.write_str("MOS 8580"),
            Self::Both => f.write_str("6581/8580"),
        }
    }
}

/// Parsed `.sid` (`PSID` / `RSID`) metadata and C64 binary payload.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidData {
    /// Container format (`PSID` or `RSID`).
    pub format: SidFormat,
    /// Header format version (`1..=4`).
    pub version: u16,
    /// Effective 16-bit C64 load address (resolved from payload header when header `loadAddress == 0`).
    pub load_address: Addr,
    /// Effective 16-bit initialization routine address (`None` when `init == 0` for `RSID` or `MUSPlayer`).
    pub init_address: Option<Addr>,
    /// 16-bit periodic play routine address (`None` when `0`, meaning IRQ/NMI driven).
    pub play_address: Option<Addr>,
    /// Total number of subtunes declared in the header (`>= 1`).
    pub songs: u16,
    /// 1-based default starting subtune.
    pub start_song: u16,
    /// 32-bit timing bitmask (`0` = VBI, `1` = CIA 1 timer per subtune).
    pub speed: u32,
    /// Song title from header offset `$16..$36`.
    pub name: String,
    /// Composer / author from header offset `$36..$56`.
    pub author: String,
    /// Release year / group from header offset `$56..$76`.
    pub released: String,
    /// Target PAL/NTSC clock standard (v2+).
    pub clock: SidClock,
    /// Primary SID chip model (v2+).
    pub sid1_model: SidModel,
    /// Optional second SID chip base address (`$D420..=$DFE0`, v3+).
    pub sid2_address: Option<Addr>,
    /// Second SID chip model (v3+).
    pub sid2_model: SidModel,
    /// Optional third SID chip base address (`$D420..=$DFE0`, v4+).
    pub sid3_address: Option<Addr>,
    /// Third SID chip model (v4+).
    pub sid3_model: SidModel,
    /// `true` when header bit 0 indicates Compute!'s Sidplayer `.mus` data.
    pub is_mus_player: bool,
    /// `true` when header bit 1 indicates `RSID` BASIC mode (or `PSID` `PlaySID`-specific samples).
    pub is_basic_or_playsid: bool,
    /// Relocation free-memory start page (`$78`, `v2NG`).
    pub reloc_start_page: u8,
    /// Number of contiguous free relocation pages (`$79`, `v2NG`).
    pub reloc_pages: u8,
    /// Raw C64 program bytes loaded at [`Self::load_address`].
    pub raw_data: Vec<u8>,
}

impl SidData {
    /// Returns a concise single-line summary suitable for [`DocumentSettings::description`](crate::state::DocumentSettings::description).
    #[must_use]
    pub fn description(&self) -> String {
        let mut out = String::new();
        if !self.name.is_empty() {
            out.push_str(&self.name);
        }
        if !self.author.is_empty() {
            if !out.is_empty() {
                out.push_str(" - ");
            }
            out.push_str(&self.author);
        }
        if !self.released.is_empty() {
            if out.is_empty() {
                out.push_str(&self.released);
            } else {
                let _ = write!(out, " ({})", self.released);
            }
        }
        if out.is_empty() {
            format!("{} v{} SID tune", self.format, self.version)
        } else {
            out
        }
    }

    /// Formats a multi-line header banner comment summarizing the `.sid` metadata and vectors.
    #[must_use]
    pub fn header_comment(&self) -> String {
        let mut lines = Vec::new();
        let title_suffix = if self.name.is_empty() {
            String::new()
        } else {
            format!(" - {}", self.name)
        };
        lines.push(format!("{} v{}{title_suffix}", self.format, self.version));
        if !self.author.is_empty() {
            lines.push(format!("Author:   {}", self.author));
        }
        if !self.released.is_empty() {
            lines.push(format!("Released: {}", self.released));
        }

        let mut hw = format!("Songs:    {} (default: {})", self.songs, self.start_song);
        if self.clock != SidClock::Unknown {
            let _ = write!(hw, " | Clock: {}", self.clock);
        }
        if self.sid1_model != SidModel::Unknown {
            let _ = write!(hw, " | SID: {}", self.sid1_model);
        }
        if self.is_mus_player {
            hw.push_str(" | Format: MUSPlayer");
        } else if self.format == SidFormat::Psid && self.is_basic_or_playsid {
            hw.push_str(" | Format: PlaySID");
        }
        lines.push(hw);

        let init_str = self.init_address.map_or_else(
            || {
                if self.format == SidFormat::Rsid && self.is_basic_or_playsid {
                    "none (BASIC)".to_string()
                } else if self.is_mus_player {
                    "none (MUS)".to_string()
                } else {
                    "none".to_string()
                }
            },
            |a| format!("${:04X}", a.0),
        );
        let play_str = self
            .play_address
            .map_or_else(|| "IRQ/NMI".to_string(), |a| format!("${:04X}", a.0));
        lines.push(format!(
            "Load:     ${:04X} | Init: {init_str} | Play: {play_str}",
            self.load_address.0
        ));

        if let Some(sid2) = self.sid2_address {
            let model = if self.sid2_model == SidModel::Unknown {
                self.sid1_model
            } else {
                self.sid2_model
            };
            lines.push(format!("SID2:     ${:04X} ({model})", sid2.0));
        }
        if let Some(sid3) = self.sid3_address {
            let model = if self.sid3_model == SidModel::Unknown {
                self.sid1_model
            } else {
                self.sid3_model
            };
            lines.push(format!("SID3:     ${:04X} ({model})", sid3.0));
        }

        lines.join("\n")
    }
}

/// Decodes a NUL-terminated fixed-width Windows-1252 / Latin-1 header field into a clean UTF-8 string.
#[must_use]
fn decode_sid_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let mut out = String::with_capacity(end);
    for &b in &bytes[..end] {
        let ch = match b {
            0x20..=0x7E => b as char,
            0x80 => '\u{20AC}',
            0x82 => '\u{201A}',
            0x83 => '\u{0192}',
            0x84 => '\u{201E}',
            0x85 => '\u{2026}',
            0x86 => '\u{2020}',
            0x87 => '\u{2021}',
            0x88 => '\u{02C6}',
            0x89 => '\u{2030}',
            0x8A => '\u{0160}',
            0x8B => '\u{2039}',
            0x8C => '\u{0152}',
            0x8E => '\u{017D}',
            0x91 => '\u{2018}',
            0x92 => '\u{2019}',
            0x93 => '\u{201C}',
            0x94 => '\u{201D}',
            0x95 => '\u{2022}',
            0x96 => '\u{2013}',
            0x97 => '\u{2014}',
            0x98 => '\u{02DC}',
            0x99 => '\u{2122}',
            0x9A => '\u{0161}',
            0x9B => '\u{203A}',
            0x9C => '\u{0153}',
            0x9E => '\u{017E}',
            0x9F => '\u{0178}',
            0xA0..=0xFF => char::from(b),
            _ => continue,
        };
        out.push(ch);
    }
    out.trim().to_string()
}

/// Decodes a v3/v4 `secondSIDAddress` or `thirdSIDAddress` header byte into a `$D420..=$DFE0` address.
///
/// Per the HVSC PSID v3/v4 specification, only even bytes in `$42..=$7E` (`$D420..=$D7E0`)
/// and `$E0..=$FE` (`$DE00..=$DFE0`) are valid extra SID base addresses.
#[must_use]
const fn decode_extra_sid_address(byte: u8) -> Option<Addr> {
    if !byte.is_multiple_of(2) {
        return None;
    }
    if matches!(byte, 0x42..=0x7E | 0xE0..=0xFE) {
        Some(Addr(0xD000 + ((byte as u16) << 4)))
    } else {
        None
    }
}

/// Reads a big-endian `u16` at `offset` from `data`.
#[must_use]
fn read_be_u16(data: &[u8], offset: usize) -> Option<u16> {
    let b0 = *data.get(offset)?;
    let b1 = *data.get(offset + 1)?;
    Some(u16::from_be_bytes([b0, b1]))
}

/// Reads a big-endian `u32` at `offset` from `data`.
#[must_use]
fn read_be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let b0 = *data.get(offset)?;
    let b1 = *data.get(offset + 1)?;
    let b2 = *data.get(offset + 2)?;
    let b3 = *data.get(offset + 3)?;
    Some(u32::from_be_bytes([b0, b1, b2, b3]))
}

/// Parses a Commodore 64 `.sid` (`PSID` / `RSID` v1–v4) binary buffer into [`SidData`].
///
/// # Examples
///
/// ```
/// use regenerator2000_core::parser::sid::{SidFormat, parse_sid};
/// use regenerator2000_core::state::Addr;
///
/// let mut bytes = vec![0u8; 0x7C];
/// bytes[0..4].copy_from_slice(b"PSID");
/// bytes[4..6].copy_from_slice(&2u16.to_be_bytes());
/// bytes[6..8].copy_from_slice(&0x007Cu16.to_be_bytes());
/// bytes[8..10].copy_from_slice(&0x1000u16.to_be_bytes());
/// bytes[10..12].copy_from_slice(&0x1000u16.to_be_bytes());
/// bytes[12..14].copy_from_slice(&0x1003u16.to_be_bytes());
/// bytes.extend_from_slice(&[0x60, 0xEA, 0xEA, 0x60]);
///
/// let sid = parse_sid(&bytes).expect("valid PSID v2 buffer");
/// assert_eq!(sid.format, SidFormat::Psid);
/// assert_eq!(sid.load_address, Addr(0x1000));
/// assert_eq!(sid.play_address, Some(Addr(0x1003)));
/// ```
///
/// # Errors
///
/// Returns an error when `data` is shorter than the declared header, lacks a `"PSID"` or `"RSID"`
/// magic signature, declares an unsupported version or invalid `dataOffset`, contains an empty
/// payload, or overflows the 64 KiB C64 address space.
pub fn parse_sid(data: &[u8]) -> Result<SidData> {
    if data.len() < PSID_V1_HEADER_SIZE {
        bail!(
            "SID file is too short ({} bytes, minimum header is {PSID_V1_HEADER_SIZE} bytes)",
            data.len()
        );
    }

    let format = match &data[0..4] {
        b"PSID" => SidFormat::Psid,
        b"RSID" => SidFormat::Rsid,
        _ => bail!("Invalid SID magic header (expected 'PSID' or 'RSID')"),
    };

    let version = read_be_u16(data, 0x04).unwrap_or(0);
    if !(1..=4).contains(&version) {
        bail!("Unsupported SID version {version} (expected 1..=4)");
    }
    if format == SidFormat::Rsid && version < 2 {
        bail!("Invalid RSID version {version} (RSID requires version 2..=4)");
    }

    let data_offset = usize::from(read_be_u16(data, 0x06).unwrap_or(0));
    let min_header = if version == 1 {
        PSID_V1_HEADER_SIZE
    } else {
        PSID_V2_HEADER_SIZE
    };
    if data_offset < min_header || data_offset >= data.len() {
        bail!(
            "Invalid SID dataOffset ${data_offset:04X} for v{version} file of {} bytes",
            data.len()
        );
    }

    let header_load = read_be_u16(data, 0x08).unwrap_or(0);
    let header_init = read_be_u16(data, 0x0A).unwrap_or(0);
    let header_play = read_be_u16(data, 0x0C).unwrap_or(0);
    let songs = read_be_u16(data, 0x0E).unwrap_or(1).max(1);
    let raw_start_song = read_be_u16(data, 0x10).unwrap_or(1);
    // Per HVSC PSID/RSID spec, `startSong == 0` or `startSong > songs` defaults to song 1.
    let start_song = if raw_start_song == 0 || raw_start_song > songs {
        1
    } else {
        raw_start_song
    };
    let speed = read_be_u32(data, 0x12).unwrap_or(0);

    let name = decode_sid_string(&data[0x16..0x36]);
    let author = decode_sid_string(&data[0x36..0x56]);
    let released = decode_sid_string(&data[0x56..0x76]);

    let (
        clock,
        sid1_model,
        sid2_address,
        sid2_model,
        sid3_address,
        sid3_model,
        is_mus_player,
        is_basic_or_playsid,
        reloc_start_page,
        reloc_pages,
    ) = if version >= 2 && data_offset >= PSID_V2_HEADER_SIZE {
        let flags = read_be_u16(data, 0x76).unwrap_or(0);
        let reloc_start = data[0x78];
        let reloc_len = data[0x79];
        let sid2_addr = if version >= 3 {
            decode_extra_sid_address(data[0x7A])
        } else {
            None
        };
        // Per HVSC v4 spec, a 3rd SID requires a valid 2nd SID and must not duplicate its address.
        let sid3_addr = if version >= 4 && sid2_addr.is_some() {
            decode_extra_sid_address(data[0x7B]).filter(|&addr| Some(addr) != sid2_addr)
        } else {
            None
        };
        (
            SidClock::from_bits(flags >> 2),
            SidModel::from_bits(flags >> 4),
            sid2_addr,
            if version >= 3 {
                SidModel::from_bits(flags >> 6)
            } else {
                SidModel::Unknown
            },
            sid3_addr,
            if version >= 4 {
                SidModel::from_bits(flags >> 8)
            } else {
                SidModel::Unknown
            },
            (flags & 0x0001) != 0,
            (flags & 0x0002) != 0,
            reloc_start,
            reloc_len,
        )
    } else {
        (
            SidClock::Unknown,
            SidModel::Unknown,
            None,
            SidModel::Unknown,
            None,
            SidModel::Unknown,
            false,
            false,
            0,
            0,
        )
    };

    let (load_address, raw_data) = if header_load == 0 {
        let payload = &data[data_offset..];
        if payload.len() < 3 {
            bail!("SID payload is too short to contain a 2-byte PRG load address and data");
        }
        let prg_load = u16::from_le_bytes([payload[0], payload[1]]);
        (Addr(prg_load), payload[2..].to_vec())
    } else {
        let payload = &data[data_offset..];
        if payload.is_empty() {
            bail!("SID file contains no C64 binary payload");
        }
        (Addr(header_load), payload.to_vec())
    };

    if usize::from(load_address.0) + raw_data.len() > 0x10000 {
        bail!(
            "SID payload (${:04X} + {} bytes) exceeds 64 KiB C64 address space",
            load_address.0,
            raw_data.len()
        );
    }

    // Per HVSC spec:
    // - `PSID` with `initAddress == 0` defaults to `loadAddress` (except pure `MUSPlayer` data).
    // - `RSID` with `initAddress == 0` is only used for BASIC tunes (no direct 6502 init vector).
    let init_address = if header_init == 0 {
        if format == SidFormat::Psid && !is_mus_player {
            Some(load_address)
        } else {
            None
        }
    } else {
        Some(Addr(header_init))
    };
    let play_address = (header_play != 0).then_some(Addr(header_play));

    Ok(SidData {
        format,
        version,
        load_address,
        init_address,
        play_address,
        songs,
        start_song,
        speed,
        name,
        author,
        released,
        clock,
        sid1_model,
        sid2_address,
        sid2_model,
        sid3_address,
        sid3_model,
        is_mus_player,
        is_basic_or_playsid,
        reloc_start_page,
        reloc_pages,
        raw_data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SidFixture<'a> {
        magic: &'a [u8; 4],
        version: u16,
        load: u16,
        init: u16,
        play: u16,
        flags: u16,
        sid2: u8,
        sid3: u8,
        payload: &'a [u8],
    }

    fn build_sid_bytes(f: &SidFixture<'_>) -> Vec<u8> {
        let header_size: u16 = if f.version == 1 { 0x0076 } else { 0x007C };
        let mut buf = vec![0u8; usize::from(header_size)];
        buf[0..4].copy_from_slice(f.magic);
        buf[4..6].copy_from_slice(&f.version.to_be_bytes());
        buf[6..8].copy_from_slice(&header_size.to_be_bytes());
        buf[8..10].copy_from_slice(&f.load.to_be_bytes());
        buf[10..12].copy_from_slice(&f.init.to_be_bytes());
        buf[12..14].copy_from_slice(&f.play.to_be_bytes());
        buf[14..16].copy_from_slice(&3u16.to_be_bytes()); // songs
        buf[16..18].copy_from_slice(&1u16.to_be_bytes()); // startSong
        buf[0x16..0x1E].copy_from_slice(b"Commando");
        buf[0x36..0x41].copy_from_slice(b"Rob Hubbard");
        buf[0x56..0x60].copy_from_slice(b"1985 Elite");
        if f.version >= 2 {
            buf[0x76..0x78].copy_from_slice(&f.flags.to_be_bytes());
            buf[0x7A] = f.sid2;
            buf[0x7B] = f.sid3;
        }
        buf.extend_from_slice(f.payload);
        buf
    }

    #[test]
    fn test_parse_psid_v2_with_prg_load_address_and_vectors() {
        // load=0 -> PRG 2-byte LE load address $1000 in payload; flags: PAL (01<<2) | 6581 (01<<4)
        let payload = [0x00, 0x10, 0x4C, 0x06, 0x10, 0x4C, 0x09, 0x10, 0x60, 0x60];
        let bytes = build_sid_bytes(&SidFixture {
            magic: b"PSID",
            version: 2,
            load: 0x0000,
            init: 0x1000,
            play: 0x1003,
            flags: (0b01 << 2) | (0b01 << 4),
            sid2: 0,
            sid3: 0,
            payload: &payload,
        });
        let sid = parse_sid(&bytes).expect("parse PSID v2");
        assert_eq!(sid.format, SidFormat::Psid);
        assert_eq!(sid.version, 2);
        assert_eq!(sid.load_address, Addr(0x1000));
        assert_eq!(sid.init_address, Some(Addr(0x1000)));
        assert_eq!(sid.play_address, Some(Addr(0x1003)));
        assert_eq!(sid.songs, 3);
        assert_eq!(sid.start_song, 1);
        assert_eq!(sid.name, "Commando");
        assert_eq!(sid.author, "Rob Hubbard");
        assert_eq!(sid.released, "1985 Elite");
        assert_eq!(sid.clock, SidClock::Pal);
        assert_eq!(sid.sid1_model, SidModel::Mos6581);
        assert_eq!(sid.raw_data, payload[2..]);
        assert!(sid.header_comment().contains("PSID v2 - Commando"));
        assert!(sid.header_comment().contains("Init: $1000 | Play: $1003"));
    }

    #[test]
    fn test_parse_psid_v4_multi_sid_and_explicit_load_address() {
        // Explicit load=$2000, init=0 (defaults to load $2000), play=$2003
        // flags: NTSC (10<<2), SID1=6581 (01<<4), SID2=8580 (10<<6), SID3=both (11<<8)
        let flags = (0b10 << 2) | (0b01 << 4) | (0b10 << 6) | (0b11 << 8);
        let bytes = build_sid_bytes(&SidFixture {
            magic: b"PSID",
            version: 4,
            load: 0x2000,
            init: 0x0000,
            play: 0x2003,
            flags,
            sid2: 0x42, // $D420
            sid3: 0xE0, // $DE00
            payload: &[0x60, 0xEA, 0xEA, 0x60],
        });
        let sid = parse_sid(&bytes).expect("parse PSID v4");
        assert_eq!(sid.load_address, Addr(0x2000));
        assert_eq!(sid.init_address, Some(Addr(0x2000)));
        assert_eq!(sid.play_address, Some(Addr(0x2003)));
        assert_eq!(sid.clock, SidClock::Ntsc);
        assert_eq!(sid.sid1_model, SidModel::Mos6581);
        assert_eq!(sid.sid2_address, Some(Addr(0xD420)));
        assert_eq!(sid.sid2_model, SidModel::Mos8580);
        assert_eq!(sid.sid3_address, Some(Addr(0xDE00)));
        assert_eq!(sid.sid3_model, SidModel::Both);
        assert!(sid.header_comment().contains("SID2:     $D420 (MOS 8580)"));
        assert!(sid.header_comment().contains("SID3:     $DE00 (6581/8580)"));
    }

    #[test]
    fn test_parse_rsid_basic_flag_keeps_init_none() {
        let payload = [
            0x01, 0x08, 0x0B, 0x08, 0x0A, 0x00, 0x9E, b'2', b'0', b'6', b'1', 0x00, 0x00, 0x00,
        ];
        let bytes = build_sid_bytes(&SidFixture {
            magic: b"RSID",
            version: 2,
            load: 0x0000,
            init: 0x0000,
            play: 0x0000,
            flags: 0x0002,
            sid2: 0,
            sid3: 0,
            payload: &payload,
        });
        let sid = parse_sid(&bytes).expect("parse RSID BASIC");
        assert_eq!(sid.format, SidFormat::Rsid);
        assert!(sid.is_basic_or_playsid);
        assert_eq!(sid.load_address, Addr(0x0801));
        assert_eq!(sid.init_address, None);
        assert_eq!(sid.play_address, None);
    }

    #[test]
    fn test_parse_sid_rejects_invalid_headers() {
        assert!(parse_sid(&[0u8; 10]).is_err());
        let bad_magic = build_sid_bytes(&SidFixture {
            magic: b"XXXX",
            version: 2,
            load: 0x1000,
            init: 0x1000,
            play: 0x1003,
            flags: 0,
            sid2: 0,
            sid3: 0,
            payload: &[0x60],
        });
        assert!(parse_sid(&bad_magic).is_err());
        let rsid_v1 = build_sid_bytes(&SidFixture {
            magic: b"RSID",
            version: 1,
            load: 0x1000,
            init: 0x1000,
            play: 0x0000,
            flags: 0,
            sid2: 0,
            sid3: 0,
            payload: &[0x60],
        });
        assert!(parse_sid(&rsid_v1).is_err());

        // Payload exceeding 64 KiB C64 address space (`$FFFF + 2 > $10000`) must be rejected.
        let overflow = build_sid_bytes(&SidFixture {
            magic: b"PSID",
            version: 2,
            load: 0xFFFE,
            init: 0xFFFE,
            play: 0x0000,
            flags: 0,
            sid2: 0,
            sid3: 0,
            payload: &[0xEA, 0xEA, 0x60],
        });
        assert!(parse_sid(&overflow).is_err());
    }

    #[test]
    fn test_parse_sid_v1_mus_rsid_start_song_and_v4_sid3_spec_rules() {
        // 1. PSID v1 ($76 header) with `startSong > songs` defaulting to 1.
        let mut v1 = vec![0u8; PSID_V1_HEADER_SIZE];
        v1[0..4].copy_from_slice(b"PSID");
        v1[4..6].copy_from_slice(&1u16.to_be_bytes());
        v1[6..8].copy_from_slice(&(PSID_V1_HEADER_SIZE as u16).to_be_bytes());
        v1[8..10].copy_from_slice(&0x1000u16.to_be_bytes());
        v1[10..12].copy_from_slice(&0x0000u16.to_be_bytes()); // defaults to load_address for PSID
        v1[12..14].copy_from_slice(&0x1003u16.to_be_bytes());
        v1[14..16].copy_from_slice(&3u16.to_be_bytes()); // songs = 3
        v1[16..18].copy_from_slice(&99u16.to_be_bytes()); // startSong > songs -> 1
        v1.extend_from_slice(&[0x60, 0xEA, 0xEA, 0x60]);
        let parsed_v1 = parse_sid(&v1).expect("parse PSID v1");
        assert_eq!(parsed_v1.version, 1);
        assert_eq!(parsed_v1.start_song, 1);
        assert_eq!(parsed_v1.init_address, Some(Addr(0x1000)));
        assert_eq!(parsed_v1.raw_data, vec![0x60, 0xEA, 0xEA, 0x60]);

        // 2. MUSPlayer (flags bit 0) with init==0 keeps init_address = None.
        let mus_bytes = build_sid_bytes(&SidFixture {
            magic: b"PSID",
            version: 2,
            load: 0x1000,
            init: 0x0000,
            play: 0x0000,
            flags: 0x0001,
            sid2: 0,
            sid3: 0,
            payload: &[0x01, 0x02, 0x03],
        });
        let parsed_mus = parse_sid(&mus_bytes).expect("parse MUSPlayer SID");
        assert!(parsed_mus.is_mus_player);
        assert_eq!(parsed_mus.init_address, None);
        assert!(parsed_mus.header_comment().contains("MUSPlayer"));
        assert!(parsed_mus.header_comment().contains("none (MUS)"));

        // 3. RSID with init==0 and BASIC flag == 0 keeps init_address = None.
        let rsid_no_init = build_sid_bytes(&SidFixture {
            magic: b"RSID",
            version: 2,
            load: 0x1000,
            init: 0x0000,
            play: 0x0000,
            flags: 0x0000,
            sid2: 0,
            sid3: 0,
            payload: &[0x60],
        });
        let parsed_rsid = parse_sid(&rsid_no_init).expect("parse RSID init=0");
        assert_eq!(parsed_rsid.init_address, None);

        // 4. v4 `sid3 == sid2` and orphan `sid3` (with `sid2 == None`) are ignored.
        let dup_sid3 = build_sid_bytes(&SidFixture {
            magic: b"PSID",
            version: 4,
            load: 0x1000,
            init: 0x1000,
            play: 0x1000,
            flags: 0,
            sid2: 0x42,
            sid3: 0x42,
            payload: &[0x60],
        });
        let parsed_dup = parse_sid(&dup_sid3).expect("parse dup sid3");
        assert_eq!(parsed_dup.sid2_address, Some(Addr(0xD420)));
        assert_eq!(parsed_dup.sid3_address, None);

        let orphan_sid3 = build_sid_bytes(&SidFixture {
            magic: b"PSID",
            version: 4,
            load: 0x1000,
            init: 0x1000,
            play: 0x1000,
            flags: 0,
            sid2: 0x00,
            sid3: 0x42,
            payload: &[0x60],
        });
        let parsed_orphan = parse_sid(&orphan_sid3).expect("parse orphan sid3");
        assert_eq!(parsed_orphan.sid2_address, None);
        assert_eq!(parsed_orphan.sid3_address, None);
    }
}
