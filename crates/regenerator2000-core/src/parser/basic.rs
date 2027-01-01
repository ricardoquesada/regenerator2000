//! Commodore BASIC tokenized stub and program parser (`V2.0`, `V3.5`, `V4.0`, and `V7.0`).
//!
//! Provides:
//! - [`find_sys_address`]: delegates to [`regenerator2000_unpacker::basic::find_sys_address`] for
//!   fast `SYS` entry-point detection.
//! - [`BasicDialect`], [`detokenize_basic_line`], and [`decode_basic_program`]: native Commodore
//!   BASIC detokenizer supporting C64/VIC-20/PET (`V2.0`), Plus/4/C16 (`V3.5`), PET (`V4.0`), and
//!   C128 (`V7.0` including `$CE`/`$FE` two-byte extended tokens) with quoted-string PETSCII
//!   guards.

use crate::state::types::{Addr, System, TargetMachine};
use regenerator2000_unpacker::basic;
use std::fmt::{self, Display, Write as _};

/// Maximum number of BASIC lines decoded in a single program walk (cycle/corruption guard).
const MAX_BASIC_LINES: usize = 4096;

/// Maximum byte length of a single tokenized BASIC line when falling back to NUL scanning.
const MAX_FALLBACK_LINE_LEN: usize = 256;

/// Commodore BASIC V2.0 keyword tokens (`$80..=$CB`).
const BASIC_V2_TOKENS: [&str; 76] = [
    "END", "FOR", "NEXT", "DATA", "INPUT#", "INPUT", "DIM", "READ", // $80..=$87
    "LET", "GOTO", "RUN", "IF", "RESTORE", "GOSUB", "RETURN", "REM", // $88..=$8F
    "STOP", "ON", "WAIT", "LOAD", "SAVE", "VERIFY", "DEF", "POKE", // $90..=$97
    "PRINT#", "PRINT", "CONT", "LIST", "CLR", "CMD", "SYS", "OPEN", // $98..=$9F
    "CLOSE", "GET", "NEW", "TAB(", "TO", "FN", "SPC(", "THEN", // $A0..=$A7
    "NOT", "STEP", "+", "-", "*", "/", "^", "AND", // $A8..=$AF
    "OR", ">", "=", "<", "SGN", "INT", "ABS", "USR", // $B0..=$B7
    "FRE", "POS", "SQR", "RND", "LOG", "EXP", "COS", "SIN", // $B8..=$BF
    "TAN", "ATN", "PEEK", "LEN", "STR$", "VAL", "ASC", "CHR$", // $C0..=$C7
    "LEFT$", "RIGHT$", "MID$", "GO", // $C8..=$CB
];

/// Commodore BASIC V3.5 / V7.0 single-byte extension tokens (`$CC..=$FD`).
const BASIC_V35_TOKENS: [&str; 50] = [
    "RGR",
    "RCLR",
    "RLUM",
    "JOY",
    "RDOT",
    "DEC",
    "HEX$",
    "ERR$", // $CC..=$D3
    "INSTR",
    "ELSE",
    "RESUME",
    "TRAP",
    "TRON",
    "TROFF",
    "SOUND",
    "VOL", // $D4..=$DB
    "AUTO",
    "PUDEF",
    "GRAPHIC",
    "PAINT",
    "CHAR",
    "BOX",
    "CIRCLE",
    "GSHAPE", // $DC..=$E3
    "SSHAPE",
    "DRAW",
    "LOCATE",
    "COLOR",
    "SCNCLR",
    "SCALE",
    "HELP",
    "DO", // $E4..=$EB
    "LOOP",
    "EXIT",
    "DIRECTORY",
    "DSAVE",
    "DLOAD",
    "HEADER",
    "SCRATCH",
    "COLLECT", // $EC..=$F3
    "COPY",
    "RENAME",
    "BACKUP",
    "DELETE",
    "RENUMBER",
    "KEY",
    "MONITOR",
    "USING", // $F4..=$FB
    "UNTIL",
    "WHILE", // $FC..=$FD
];

/// Commodore BASIC V4.0 extension tokens (`$CC..=$DA`, PET 4.0).
const BASIC_V40_TOKENS: [&str; 15] = [
    "CONCAT",
    "DOPEN",
    "DCLOSE",
    "RECORD",
    "HEADER",
    "COLLECT",
    "BACKUP",
    "COPY", // $CC..=$D3
    "APPEND",
    "DSAVE",
    "DLOAD",
    "CATALOG",
    "RENAME",
    "SCRATCH",
    "DIRECTORY", // $D4..=$DA
];

/// Commodore BASIC dialect governing keyword token decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BasicDialect {
    /// BASIC V2.0 (C64, VIC-20, PET 2.0).
    V2,
    /// BASIC V3.5 (Plus/4, C16).
    V35,
    /// BASIC V4.0 (PET 4.0).
    V4,
    /// BASIC V7.0 (C128, including `$CE` and `$FE` two-byte prefix tokens).
    V7,
}

impl BasicDialect {
    /// Selects the Commodore BASIC dialect for `system`, or returns `None` for non-BASIC targets
    /// (such as `1541`/`1571`/`1581` disk drives or custom non-Commodore targets).
    #[must_use]
    pub fn for_system(system: &System) -> Option<Self> {
        match system {
            System::C64 | System::Vic20 | System::Pet20 => Some(Self::V2),
            System::Plus4 | System::C16 => Some(Self::V35),
            System::Pet40 => Some(Self::V4),
            System::C128 => Some(Self::V7),
            System::C1541 | System::C1571 | System::C1581 | System::Custom(_) => None,
        }
    }

    #[must_use]
    const fn lookup_v7_ce_token(sub: u8) -> Option<&'static str> {
        match sub {
            0x02 => Some("POT"),
            0x03 => Some("BUMP"),
            0x04 => Some("PEN"),
            0x05 => Some("RSPPOS"),
            0x06 => Some("RSPRITE"),
            0x07 => Some("RSPCOLOR"),
            0x08 => Some("XOR"),
            0x09 => Some("RWINDOW"),
            0x0A => Some("POINTER"),
            _ => None,
        }
    }

    #[must_use]
    const fn lookup_v7_fe_token(sub: u8) -> Option<&'static str> {
        match sub {
            0x02 => Some("BANK"),
            0x03 => Some("FILTER"),
            0x04 => Some("PLAY"),
            0x05 => Some("TEMPO"),
            0x06 => Some("MOVSPR"),
            0x07 => Some("SPRITE"),
            0x08 => Some("SPRCOLOR"),
            0x09 => Some("RREG"),
            0x0A => Some("ENVELOPE"),
            0x0B => Some("SLEEP"),
            0x0C => Some("CATALOG"),
            0x0D => Some("DOPEN"),
            0x0E => Some("APPEND"),
            0x0F => Some("DCLOSE"),
            0x10 => Some("BSAVE"),
            0x11 => Some("BLOAD"),
            0x12 => Some("RECORD"),
            0x13 => Some("CONCAT"),
            0x14 => Some("DVERIFY"),
            0x15 => Some("DCLEAR"),
            0x16 => Some("SPRSAV"),
            0x17 => Some("COLLISION"),
            0x18 => Some("BEGIN"),
            0x19 => Some("BEND"),
            0x1A => Some("WINDOW"),
            0x1B => Some("BOOT"),
            0x1C => Some("WIDTH"),
            0x1D => Some("SPRDEF"),
            0x1E => Some("QUIT"),
            0x1F => Some("STASH"),
            0x21 => Some("FETCH"),
            0x23 => Some("SWAP"),
            0x24 => Some("OFF"),
            0x25 => Some("FAST"),
            0x26 => Some("SLOW"),
            _ => None,
        }
    }

    #[must_use]
    const fn lookup_single_token(self, byte: u8) -> Option<&'static str> {
        if byte >= 0x80 && byte <= 0xCB {
            return Some(BASIC_V2_TOKENS[(byte - 0x80) as usize]);
        }
        match self {
            Self::V2 => None,
            Self::V35 => {
                if byte >= 0xCC && byte <= 0xFD {
                    Some(BASIC_V35_TOKENS[(byte - 0xCC) as usize])
                } else {
                    None
                }
            }
            Self::V4 => {
                if byte >= 0xCC && byte <= 0xDA {
                    Some(BASIC_V40_TOKENS[(byte - 0xCC) as usize])
                } else {
                    None
                }
            }
            Self::V7 => {
                if byte == 0xCE || byte == 0xFE {
                    None
                } else if byte >= 0xCC && byte <= 0xFD {
                    Some(BASIC_V35_TOKENS[(byte - 0xCC) as usize])
                } else {
                    None
                }
            }
        }
    }
}

impl Display for BasicDialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V2 => f.write_str("BASIC V2.0"),
            Self::V35 => f.write_str("BASIC V3.5"),
            Self::V4 => f.write_str("BASIC V4.0"),
            Self::V7 => f.write_str("BASIC V7.0"),
        }
    }
}

/// A single decoded Commodore BASIC line inside a loaded binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedBasicLine {
    /// Byte offset of the 2-byte next-line pointer in `raw_data`.
    pub offset: usize,
    /// Runtime 16-bit address of this BASIC line.
    pub address: Addr,
    /// 16-bit little-endian next-line pointer (`bytes 0..2`).
    pub next_line_addr: Addr,
    /// 16-bit unsigned BASIC line number (`bytes 2..4`).
    pub line_number: u16,
    /// Exclusive byte offset of this line (immediately after its `$00` EOL byte).
    pub end_offset: usize,
    /// Decoded human-readable BASIC statement (for example, `"10 SYS 2061"`).
    pub text: String,
    /// First executable `SYS` machine-code target address parsed from this line, if any.
    pub sys_target: Option<Addr>,
    /// All executable `SYS` machine-code target addresses parsed from this line (excluding
    /// quoted strings, `REM`, and `DATA` statements).
    pub sys_targets: Vec<Addr>,
}

/// A decoded Commodore BASIC program (chain of [`DecodedBasicLine`] entries plus optional
/// `$00 $00` end-of-program terminator).
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedBasicProgram {
    /// Active [`BasicDialect`] used for detokenization.
    pub dialect: BasicDialect,
    /// Inclusive start byte offset in `raw_data`.
    pub start_offset: usize,
    /// Exclusive end byte offset in `raw_data` (including the 2-byte `$00 $00` terminator when present).
    pub end_offset: usize,
    /// Byte offset of the `$00 $00` end-of-program terminator, if present.
    pub terminator_offset: Option<usize>,
    /// Decoded BASIC lines in memory order.
    pub lines: Vec<DecodedBasicLine>,
    /// First `SYS` machine-code target address found in the program, if any.
    pub first_sys_target: Option<Addr>,
}

/// Formats a PETSCII control or graphic byte encountered inside quotes or outside tokens.
fn push_petscii_byte(out: &mut String, byte: u8) {
    match byte {
        0x20..=0x5B | 0x5D => out.push(byte as char),
        0x5C => out.push('£'),
        0x5E => out.push('^'),
        0x5F => out.push_str("<-"),
        0x05 => out.push_str("{WHT}"),
        0x0E => out.push_str("{LOWER}"),
        0x11 => out.push_str("{DOWN}"),
        0x12 => out.push_str("{RVS ON}"),
        0x13 => out.push_str("{HOME}"),
        0x14 => out.push_str("{DEL}"),
        0x1C => out.push_str("{RED}"),
        0x1D => out.push_str("{RIGHT}"),
        0x1E => out.push_str("{GRN}"),
        0x1F => out.push_str("{BLU}"),
        0x81 => out.push_str("{ORNG}"),
        0x85 => out.push_str("{F1}"),
        0x86 => out.push_str("{F3}"),
        0x87 => out.push_str("{F5}"),
        0x88 => out.push_str("{F7}"),
        0x89 => out.push_str("{F2}"),
        0x8A => out.push_str("{F4}"),
        0x8B => out.push_str("{F6}"),
        0x8C => out.push_str("{F8}"),
        0x8E => out.push_str("{UPPER}"),
        0x90 => out.push_str("{BLK}"),
        0x91 => out.push_str("{UP}"),
        0x92 => out.push_str("{RVS OFF}"),
        0x93 => out.push_str("{CLR}"),
        0x94 => out.push_str("{INST}"),
        0x95 => out.push_str("{BRN}"),
        0x96 => out.push_str("{LRED}"),
        0x97 => out.push_str("{GRY1}"),
        0x98 => out.push_str("{GRY2}"),
        0x99 => out.push_str("{LGRN}"),
        0x9A => out.push_str("{LBLU}"),
        0x9B => out.push_str("{GRY3}"),
        0x9C => out.push_str("{PUR}"),
        0x9D => out.push_str("{LEFT}"),
        0x9E => out.push_str("{YEL}"),
        0x9F => out.push_str("{CYN}"),
        0xFF => out.push_str("{PI}"),
        _ => {
            let _ = write!(out, "{{${byte:02X}}}");
        }
    }
}

/// Detokenizes a single Commodore BASIC line body (excluding the 2-byte link pointer, 2-byte
/// line number, and trailing `$00` EOL marker) using `dialect`.
///
/// Mirrors the real Commodore BASIC ROM `LIST` behavior: only double quotes (`"`) suppress
/// keyword token expansion, so tokens embedded inside `REM` lines (such as those produced by
/// BASIC tools or crunchers) still expand identically to a real Commodore machine.
///
/// # Examples
///
/// ```
/// use regenerator2000_core::parser::basic::{BasicDialect, detokenize_basic_line};
///
/// let body = [0x9E, b' ', b'2', b'0', b'6', b'1'];
/// assert_eq!(detokenize_basic_line(10, &body, BasicDialect::V2), "10 SYS 2061");
/// ```
#[must_use]
pub fn detokenize_basic_line(line_number: u16, body: &[u8], dialect: BasicDialect) -> String {
    let mut out = String::with_capacity(body.len() + 16);
    let _ = write!(out, "{line_number} ");

    let mut in_quotes = false;
    let mut i = 0;

    while i < body.len() {
        let b = body[i];
        if b == 0x00 {
            break;
        }

        if b == b'"' {
            in_quotes = !in_quotes;
            out.push('"');
            i += 1;
            continue;
        }

        if in_quotes {
            push_petscii_byte(&mut out, b);
            i += 1;
            continue;
        }

        // Outside quotes: decode BASIC tokens (matching Commodore ROM `LIST`).
        if dialect == BasicDialect::V7
            && (b == 0xCE || b == 0xFE)
            && let Some(&sub) = body.get(i + 1)
        {
            let kw = if b == 0xCE {
                BasicDialect::lookup_v7_ce_token(sub)
            } else {
                BasicDialect::lookup_v7_fe_token(sub)
            };
            if let Some(keyword) = kw {
                out.push_str(keyword);
                i += 2;
                continue;
            }
        }

        if b == 0xFF {
            out.push_str("{PI}");
            i += 1;
            continue;
        }

        if let Some(keyword) = dialect.lookup_single_token(b) {
            out.push_str(keyword);
            i += 1;
            continue;
        }

        push_petscii_byte(&mut out, b);
        i += 1;
    }

    out.trim_end().to_string()
}

/// Parses a static Commodore BASIC numeric `SYS` argument starting at `slice[idx]` (supporting
/// spaces, parentheses, decimal literals, and tokenized/ASCII `+`/`-` arithmetic).
///
/// Returns `(parsed_addr, next_index)` when a valid `0..=65535` constant expression is parsed.
#[must_use]
fn parse_static_sys_expr(slice: &[u8], start_idx: usize) -> Option<(Addr, usize)> {
    const TOKEN_PLUS: u8 = 0xAA;
    const TOKEN_MINUS: u8 = 0xAB;

    let mut i = start_idx;
    let mut acc: i64 = 0;
    let mut sign: i64 = 1;
    let mut saw_term = false;

    while i < slice.len() {
        while i < slice.len() && matches!(slice[i], b' ' | b'(' | b')') {
            i += 1;
        }
        if i >= slice.len() {
            break;
        }
        if !slice[i].is_ascii_digit() {
            // Stop cleanly on statement delimiters (`:` or `$00`) if we already parsed a value.
            if saw_term && matches!(slice[i], b':' | 0x00) {
                break;
            }
            return None;
        }
        let mut num: i64 = 0;
        while i < slice.len() && slice[i].is_ascii_digit() {
            num = num
                .saturating_mul(10)
                .saturating_add(i64::from(slice[i] - b'0'));
            i += 1;
        }
        acc = acc.saturating_add(sign * num);
        saw_term = true;

        while i < slice.len() && matches!(slice[i], b' ' | b')') {
            i += 1;
        }
        if i >= slice.len() {
            break;
        }
        match slice[i] {
            TOKEN_PLUS | b'+' => {
                sign = 1;
                i += 1;
            }
            TOKEN_MINUS | b'-' => {
                sign = -1;
                i += 1;
            }
            b':' | 0x00 => break,
            _ => return None,
        }
    }

    if !saw_term {
        return None;
    }
    u16::try_from(acc).ok().map(|addr| (Addr(addr), i))
}

/// Extracts all executable `SYS` machine-code target addresses from a tokenized BASIC line `body`.
///
/// Tracks double quotes (`"`), stops at `$00` or `REM` (`$8F`), skips `DATA` (`$83`) payload
/// until the next unquoted `:`, and continues scanning past dynamic expressions (e.g. `SYS A:SYS 2061`)
/// so PETSCII `{YEL}` (`$9E`) inside strings never produces false positives and multi-`SYS` lines
/// capture every static target.
#[must_use]
fn extract_sys_targets(body: &[u8]) -> Vec<Addr> {
    const TOKEN_DATA: u8 = 0x83;
    const TOKEN_REM: u8 = 0x8F;
    const TOKEN_SYS: u8 = 0x9E;

    let mut targets = Vec::new();
    let mut in_quotes = false;
    let mut in_data = false;
    let mut i = 0;

    while i < body.len() {
        let b = body[i];
        if b == 0x00 {
            break;
        }
        if b == b'"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if in_quotes {
            i += 1;
            continue;
        }
        if in_data {
            if b == b':' {
                in_data = false;
            }
            i += 1;
            continue;
        }
        match b {
            TOKEN_REM => break,
            TOKEN_DATA => {
                in_data = true;
                i += 1;
            }
            TOKEN_SYS => {
                if let Some((addr, next_i)) = parse_static_sys_expr(body, i + 1) {
                    if !targets.contains(&addr) {
                        targets.push(addr);
                    }
                    i = next_i;
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }

    targets
}

/// Decodes a tokenized Commodore BASIC program starting at `start_offset` within
/// `data[start_offset..end_limit]`, where `start_addr` is the 16-bit runtime address at
/// `start_offset`.
///
/// Walks the 16-bit next-line pointer chain until the `$00 $00` end-of-program terminator (or
/// `end_limit`), detokenizing every line and extracting any executable `SYS` target addresses.
///
/// # Examples
///
/// ```
/// use regenerator2000_core::parser::basic::{BasicDialect, decode_basic_program};
/// use regenerator2000_core::state::Addr;
///
/// // 10 SYS 2061 at $0801, followed by $0000 terminator.
/// let prg = [0x0C, 0x08, 0x0A, 0x00, 0x9E, b' ', b'2', b'0', b'6', b'1', 0x00, 0x00, 0x00];
/// let prog = decode_basic_program(&prg, Addr(0x0801), 0, prg.len(), BasicDialect::V2)
///     .expect("valid BASIC V2 stub");
/// assert_eq!(prog.lines[0].text, "10 SYS 2061");
/// assert_eq!(prog.first_sys_target, Some(Addr(2061)));
/// ```
///
/// # Errors
///
/// Returns an error string when `start_offset` is out of bounds, no valid BASIC lines can be
/// decoded, or a next-line pointer is malformed or cyclic.
pub fn decode_basic_program(
    data: &[u8],
    start_addr: Addr,
    start_offset: usize,
    end_limit: usize,
    dialect: BasicDialect,
) -> Result<DecodedBasicProgram, String> {
    let limit = end_limit.min(data.len());
    if start_offset >= limit {
        return Err("BASIC start offset is out of bounds".to_string());
    }

    let mut offset = start_offset;
    let mut lines = Vec::new();
    let mut first_sys_target = None;
    let mut terminator_offset = None;

    while offset + 2 <= limit && lines.len() < MAX_BASIC_LINES {
        let next_ptr = u16::from_le_bytes([data[offset], data[offset + 1]]);
        if next_ptr == 0 {
            if lines.is_empty() {
                return Err("No BASIC lines found (immediate $0000 terminator)".to_string());
            }
            terminator_offset = Some(offset);
            offset += 2;
            break;
        }

        if offset + 5 > limit {
            if lines.is_empty() {
                return Err("Not enough bytes for a valid Commodore BASIC line".to_string());
            }
            break;
        }

        let rel_offset = offset - start_offset;
        let Some(line_addr_u16) = usize::from(start_addr.0)
            .checked_add(rel_offset)
            .and_then(|a| u16::try_from(a).ok())
        else {
            if lines.is_empty() {
                return Err("BASIC line address exceeds $FFFF".to_string());
            }
            break;
        };
        let line_addr = Addr(line_addr_u16);
        let line_number = u16::from_le_bytes([data[offset + 2], data[offset + 3]]);

        // Translate 16-bit next_ptr into a forward slice offset (rejecting wraparound past `$FFFF`).
        let expected_next = next_ptr
            .checked_sub(line_addr.0)
            .and_then(|delta| usize::from(delta).checked_add(offset))
            .filter(|&nxt| {
                nxt > offset + 4 && nxt <= limit && nxt - offset <= MAX_FALLBACK_LINE_LEN
            });

        let line_end = if let Some(nxt) = expected_next
            && data.get(nxt - 1) == Some(&0x00)
        {
            nxt
        } else {
            // Fallback for crack stubs with bogus next-line pointers: require a NUL byte within
            // `MAX_FALLBACK_LINE_LEN` and a `$00 $00` end marker right after it.
            let scan_end = (offset + MAX_FALLBACK_LINE_LEN).min(limit);
            let Some(nul_rel) = data[offset + 4..scan_end].iter().position(|&b| b == 0x00) else {
                if lines.is_empty() {
                    return Err(format!(
                        "Invalid BASIC next-line pointer ${next_ptr:04X} at ${:04X} (no $00 line terminator found)",
                        line_addr.0
                    ));
                }
                break;
            };
            let cand_end = offset + 4 + nul_rel + 1;
            let wraps_64k = usize::from(start_addr.0) + (cand_end - start_offset) > 0x10000;
            let followed_by_eop =
                cand_end + 2 <= limit && data[cand_end] == 0x00 && data[cand_end + 1] == 0x00;
            if wraps_64k || !followed_by_eop {
                if lines.is_empty() {
                    return Err(format!(
                        "Invalid BASIC next-line pointer ${next_ptr:04X} at ${:04X}",
                        line_addr.0
                    ));
                }
                break;
            }
            cand_end
        };

        let body = &data[offset + 4..line_end - 1];
        let text = detokenize_basic_line(line_number, body, dialect);
        let sys_targets = extract_sys_targets(body);
        let sys_target = sys_targets.first().copied();
        if first_sys_target.is_none() {
            first_sys_target = sys_target;
        }

        lines.push(DecodedBasicLine {
            offset,
            address: line_addr,
            next_line_addr: Addr(next_ptr),
            line_number,
            end_offset: line_end,
            text,
            sys_target,
            sys_targets,
        });

        offset = line_end;
    }

    if lines.is_empty() {
        return Err("No valid Commodore BASIC lines found at cursor".to_string());
    }

    Ok(DecodedBasicProgram {
        dialect,
        start_offset,
        end_offset: offset,
        terminator_offset,
        lines,
        first_sys_target,
    })
}

/// Infers the default Commodore [`System`] for a standard BASIC program start address, if any.
///
/// Recognizes C64 (`$0801`), C128 (`$1C01`), Plus/4 & C16 (`$1001`, also used by unexpanded
/// VIC-20), PET 4.0 (`$0401`, also used by PET 2.0), and expanded VIC-20 (`$1201`).
///
/// # Examples
///
/// ```
/// use regenerator2000_core::parser::basic::suggested_system_for_basic_start;
/// use regenerator2000_core::state::{Addr, System};
///
/// assert_eq!(suggested_system_for_basic_start(Addr(0x0801)), Some(System::C64));
/// assert_eq!(suggested_system_for_basic_start(Addr(0x1C01)), Some(System::C128));
/// assert_eq!(suggested_system_for_basic_start(Addr(0x1000)), None);
/// ```
#[must_use]
pub fn suggested_system_for_basic_start(origin: Addr) -> Option<System> {
    match origin.0 {
        0x0801 => Some(System::C64),
        0x1C01 => Some(System::C128),
        0x1001 => Some(System::Plus4),
        0x0401 => Some(System::Pet40),
        0x1201 => Some(System::Vic20),
        _ => None,
    }
}

/// Returns `true` when `origin` is a standard Commodore BASIC start address for `system`.
///
/// Queries [`TargetMachine::default_basic_start`] (`$0801` on C64, `$1C01` on C128, `$1001` on
/// Plus/4, C16, and unexpanded VIC-20, `$0401` on PET), plus expanded VIC-20 BASIC start
/// addresses (`$0401` for +3 KiB and `$1201` for +8/16/24 KiB).
///
/// # Examples
///
/// ```
/// use regenerator2000_core::parser::basic::is_basic_start_for_system;
/// use regenerator2000_core::state::{Addr, System};
///
/// assert!(is_basic_start_for_system(Addr(0x0801), &System::C64));
/// assert!(!is_basic_start_for_system(Addr(0x1001), &System::C64));
/// assert!(is_basic_start_for_system(Addr(0x1001), &System::Plus4));
/// assert!(is_basic_start_for_system(Addr(0x1C01), &System::C128));
/// assert!(is_basic_start_for_system(Addr(0x1201), &System::Vic20));
/// ```
#[must_use]
pub fn is_basic_start_for_system(origin: Addr, system: &System) -> bool {
    let machine = TargetMachine::from(system);
    if !machine.is_commodore_basic() {
        return false;
    }
    origin.0 == machine.default_basic_start()
        || (matches!(system, System::Vic20) && matches!(origin.0, 0x0401 | 0x1201))
}

/// Conservatively detects and decodes a Commodore BASIC program at offset `0` of `data`.
///
/// Intended for automatic decode-on-load of `.prg` binaries loaded at standard BASIC start
/// addresses. Requires `decode_basic_program` to succeed, at least one line body to contain a
/// tokenized BASIC keyword byte (`>= $80`), and either a `$00 $00` end-of-BASIC terminator or at
/// least one parsed `SYS` target so raw machine code that happens to load at `$0801` is ignored.
#[must_use]
pub fn detect_basic_program(
    data: &[u8],
    origin: Addr,
    dialect: BasicDialect,
) -> Option<DecodedBasicProgram> {
    let program = decode_basic_program(data, origin, 0, data.len(), dialect).ok()?;
    let has_keyword_token = program.lines.iter().any(|line| {
        data.get(line.offset + 4..line.end_offset.saturating_sub(1))
            .is_some_and(|body| body.iter().any(|&b| b >= 0x80))
    });
    let has_terminator_or_sys =
        program.terminator_offset.is_some() || program.first_sys_target.is_some();
    if has_keyword_token && has_terminator_or_sys {
        Some(program)
    } else {
        None
    }
}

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

    #[test]
    fn test_decode_basic_v2_multiline_with_quotes_and_rem() {
        // Line 10 @ $0801: PRINT "{CLR}HI"  (next=$080F, len=14)
        //   $0801: 0F 08 | 0A 00 | 99 22 93 48 49 22 00  (wait: 2+2+7 = 11 -> $080C)
        // Line 20 @ $080C: REM OK
        // Line 30 @ $0815: SYS 2080
        let mut mem = Vec::new();
        // Line 10 ($0801..$080C, next=$080C)
        mem.extend_from_slice(&[
            0x0C, 0x08, 0x0A, 0x00, 0x99, b'"', 0x93, b'H', b'I', b'"', 0x00,
        ]);
        // Line 20 ($080C..$0815, next=$0815): REM HI
        mem.extend_from_slice(&[0x15, 0x08, 0x14, 0x00, 0x8F, b' ', b'O', b'K', 0x00]);
        // Line 30 ($0815..$0820, next=$0820): SYS 2080
        mem.extend_from_slice(&[
            0x20, 0x08, 0x1E, 0x00, 0x9E, b' ', b'2', b'0', b'8', b'0', 0x00,
        ]);
        // Terminator $00 $00 @ $0820..$0822, followed by machine code (RTS)
        mem.extend_from_slice(&[0x00, 0x00, 0x60]);

        let prog = decode_basic_program(&mem, Addr(0x0801), 0, mem.len(), BasicDialect::V2)
            .expect("decode 3-line BASIC V2");
        assert_eq!(prog.lines.len(), 3);
        assert_eq!(prog.lines[0].text, "10 PRINT\"{CLR}HI\"");
        assert_eq!(prog.lines[1].text, "20 REM OK");
        assert_eq!(prog.lines[2].text, "30 SYS 2080");
        assert_eq!(prog.lines[2].sys_target, Some(Addr(2080)));
        assert_eq!(prog.first_sys_target, Some(Addr(2080)));
        assert_eq!(prog.terminator_offset, Some(0x1F));
        assert_eq!(prog.end_offset, 0x21);
    }

    #[test]
    fn test_decode_basic_v7_c128_two_byte_tokens() {
        // 10 BANK 15:SPRITE 1,1
        let body = [0xFE, 0x02, b'1', b'5', b':', 0xFE, 0x07, b'1', b',', b'1'];
        let text = detokenize_basic_line(10, &body, BasicDialect::V7);
        assert_eq!(text, "10 BANK15:SPRITE1,1");

        // 20 A=POINTER(B)
        let body2 = [b'A', 0xB2, 0xCE, 0x0A, b'(', b'B', b')'];
        assert_eq!(
            detokenize_basic_line(20, &body2, BasicDialect::V7),
            "20 A=POINTER(B)"
        );
    }

    #[test]
    fn test_decode_basic_v35_and_v40_dialects() {
        // Plus/4 V3.5: 10 GRAPHIC 1:COLOR 0,1
        let body35 = [0xDE, b'1', b':', 0xE7, b'0', b',', b'1'];
        assert_eq!(
            detokenize_basic_line(10, &body35, BasicDialect::V35),
            "10 GRAPHIC1:COLOR0,1"
        );

        // PET V4.0: 10 CATALOG
        let body40 = [0xD7];
        assert_eq!(
            detokenize_basic_line(10, &body40, BasicDialect::V4),
            "10 CATALOG"
        );
    }

    #[test]
    fn test_all_v2_tokens_and_pi() {
        let expected_v2: &[(u8, &str)] = &[
            (0x80, "END"),
            (0x81, "FOR"),
            (0x82, "NEXT"),
            (0x83, "DATA"),
            (0x84, "INPUT#"),
            (0x85, "INPUT"),
            (0x86, "DIM"),
            (0x87, "READ"),
            (0x88, "LET"),
            (0x89, "GOTO"),
            (0x8A, "RUN"),
            (0x8B, "IF"),
            (0x8C, "RESTORE"),
            (0x8D, "GOSUB"),
            (0x8E, "RETURN"),
            (0x8F, "REM"),
            (0x90, "STOP"),
            (0x91, "ON"),
            (0x92, "WAIT"),
            (0x93, "LOAD"),
            (0x94, "SAVE"),
            (0x95, "VERIFY"),
            (0x96, "DEF"),
            (0x97, "POKE"),
            (0x98, "PRINT#"),
            (0x99, "PRINT"),
            (0x9A, "CONT"),
            (0x9B, "LIST"),
            (0x9C, "CLR"),
            (0x9D, "CMD"),
            (0x9E, "SYS"),
            (0x9F, "OPEN"),
            (0xA0, "CLOSE"),
            (0xA1, "GET"),
            (0xA2, "NEW"),
            (0xA3, "TAB("),
            (0xA4, "TO"),
            (0xA5, "FN"),
            (0xA6, "SPC("),
            (0xA7, "THEN"),
            (0xA8, "NOT"),
            (0xA9, "STEP"),
            (0xAA, "+"),
            (0xAB, "-"),
            (0xAC, "*"),
            (0xAD, "/"),
            (0xAE, "^"),
            (0xAF, "AND"),
            (0xB0, "OR"),
            (0xB1, ">"),
            (0xB2, "="),
            (0xB3, "<"),
            (0xB4, "SGN"),
            (0xB5, "INT"),
            (0xB6, "ABS"),
            (0xB7, "USR"),
            (0xB8, "FRE"),
            (0xB9, "POS"),
            (0xBA, "SQR"),
            (0xBB, "RND"),
            (0xBC, "LOG"),
            (0xBD, "EXP"),
            (0xBE, "COS"),
            (0xBF, "SIN"),
            (0xC0, "TAN"),
            (0xC1, "ATN"),
            (0xC2, "PEEK"),
            (0xC3, "LEN"),
            (0xC4, "STR$"),
            (0xC5, "VAL"),
            (0xC6, "ASC"),
            (0xC7, "CHR$"),
            (0xC8, "LEFT$"),
            (0xC9, "RIGHT$"),
            (0xCA, "MID$"),
            (0xCB, "GO"),
            (0xFF, "{PI}"),
        ];

        for &(tok, kw) in expected_v2 {
            assert_eq!(
                detokenize_basic_line(10, &[tok], BasicDialect::V2),
                format!("10 {kw}"),
                "BASIC V2.0 token ${tok:02X}"
            );
        }
        // V3.5/V4.0/V7.0 extension bytes must NOT decode as keywords in V2.0
        assert_eq!(
            detokenize_basic_line(10, &[0xCC], BasicDialect::V2),
            "10 {$CC}",
            "V2.0 must not decode $CC"
        );
        assert_eq!(
            detokenize_basic_line(10, &[0xFE, 0x02], BasicDialect::V2),
            "10 {$FE}{$02}",
            "V2.0 must not decode V7 $FE prefix"
        );
    }

    #[test]
    fn test_all_v35_tokens_and_multiline_program() {
        let expected_v35: &[(u8, &str)] = &[
            (0xCC, "RGR"),
            (0xCD, "RCLR"),
            (0xCE, "RLUM"),
            (0xCF, "JOY"),
            (0xD0, "RDOT"),
            (0xD1, "DEC"),
            (0xD2, "HEX$"),
            (0xD3, "ERR$"),
            (0xD4, "INSTR"),
            (0xD5, "ELSE"),
            (0xD6, "RESUME"),
            (0xD7, "TRAP"),
            (0xD8, "TRON"),
            (0xD9, "TROFF"),
            (0xDA, "SOUND"),
            (0xDB, "VOL"),
            (0xDC, "AUTO"),
            (0xDD, "PUDEF"),
            (0xDE, "GRAPHIC"),
            (0xDF, "PAINT"),
            (0xE0, "CHAR"),
            (0xE1, "BOX"),
            (0xE2, "CIRCLE"),
            (0xE3, "GSHAPE"),
            (0xE4, "SSHAPE"),
            (0xE5, "DRAW"),
            (0xE6, "LOCATE"),
            (0xE7, "COLOR"),
            (0xE8, "SCNCLR"),
            (0xE9, "SCALE"),
            (0xEA, "HELP"),
            (0xEB, "DO"),
            (0xEC, "LOOP"),
            (0xED, "EXIT"),
            (0xEE, "DIRECTORY"),
            (0xEF, "DSAVE"),
            (0xF0, "DLOAD"),
            (0xF1, "HEADER"),
            (0xF2, "SCRATCH"),
            (0xF3, "COLLECT"),
            (0xF4, "COPY"),
            (0xF5, "RENAME"),
            (0xF6, "BACKUP"),
            (0xF7, "DELETE"),
            (0xF8, "RENUMBER"),
            (0xF9, "KEY"),
            (0xFA, "MONITOR"),
            (0xFB, "USING"),
            (0xFC, "UNTIL"),
            (0xFD, "WHILE"),
        ];

        for &(tok, kw) in expected_v35 {
            assert_eq!(
                detokenize_basic_line(10, &[tok], BasicDialect::V35),
                format!("10 {kw}"),
                "BASIC V3.5 token ${tok:02X}"
            );
        }
        // V3.5 also inherits V2.0 tokens and does NOT decode V7.0 $FE prefix
        assert_eq!(
            detokenize_basic_line(10, &[0x99, b'"', 0xDE, b'"'], BasicDialect::V35),
            "10 PRINT\"{$DE}\"",
            "quotes must suppress V3.5 token expansion"
        );
        assert_eq!(
            detokenize_basic_line(10, &[0xFE, 0x02], BasicDialect::V35),
            "10 {$FE}{$02}",
            "V3.5 must not decode V7 $FE prefix"
        );

        // Multi-line Plus/4 BASIC V3.5 program at $1001
        let prg = build_basic_prg(
            0x1001,
            &[
                (10, &[0xDE, b'1', b',', b'1', b':', 0xE7, b'0', b',', b'1']),
                (
                    20,
                    &[
                        0xEB, 0xFC, 0xCF, b'(', b'1', b')', b':', 0xE2, b'1', b',', b'8', b'0',
                        b',', b'8', b'0', b',', b'2', b'0', b':', 0xEC,
                    ],
                ),
                (30, &[0xDA, b'1', b',', b'5', b'0', b'0', b',', b'1', b'0']),
                (40, &[0x9E, b' ', b'4', b'2', b'0', b'0']),
            ],
        );
        let decoded = decode_basic_program(&prg, Addr(0x1001), 0, prg.len(), BasicDialect::V35)
            .expect("decode Plus/4 BASIC V3.5 program");
        assert_eq!(decoded.lines.len(), 4);
        assert_eq!(decoded.lines[0].text, "10 GRAPHIC1,1:COLOR0,1");
        assert_eq!(
            decoded.lines[1].text,
            "20 DOUNTILJOY(1):CIRCLE1,80,80,20:LOOP"
        );
        assert_eq!(decoded.lines[2].text, "30 SOUND1,500,10");
        assert_eq!(decoded.lines[3].text, "40 SYS 4200");
        assert_eq!(decoded.first_sys_target, Some(Addr(4200)));
        assert_eq!(
            BasicDialect::for_system(&System::Plus4),
            Some(BasicDialect::V35)
        );
        assert_eq!(
            BasicDialect::for_system(&System::C16),
            Some(BasicDialect::V35)
        );
    }

    #[test]
    fn test_all_v40_tokens_and_multiline_program() {
        let expected_v40: &[(u8, &str)] = &[
            (0xCC, "CONCAT"),
            (0xCD, "DOPEN"),
            (0xCE, "DCLOSE"),
            (0xCF, "RECORD"),
            (0xD0, "HEADER"),
            (0xD1, "COLLECT"),
            (0xD2, "BACKUP"),
            (0xD3, "COPY"),
            (0xD4, "APPEND"),
            (0xD5, "DSAVE"),
            (0xD6, "DLOAD"),
            (0xD7, "CATALOG"),
            (0xD8, "RENAME"),
            (0xD9, "SCRATCH"),
            (0xDA, "DIRECTORY"),
        ];

        for &(tok, kw) in expected_v40 {
            assert_eq!(
                detokenize_basic_line(10, &[tok], BasicDialect::V4),
                format!("10 {kw}"),
                "BASIC V4.0 token ${tok:02X}"
            );
        }
        // V3.5/V7.0-only bytes past $DA must NOT decode as keywords in V4.0
        assert_eq!(
            detokenize_basic_line(10, &[0xDE], BasicDialect::V4),
            "10 {$DE}",
            "V4.0 must not decode $DE (GRAPHIC)"
        );

        // Multi-line PET 4.0 program at $0401
        let prg = build_basic_prg(
            0x0401,
            &[
                (10, &[0xDA, b'D', b'0']),
                (
                    20,
                    &[0xCD, b'#', b'2', b',', b'"', b'T', b'E', b'S', b'T', b'"'],
                ),
                (30, &[0xCE, b'#', b'2']),
                (40, &[0x9E, b'(', b'1', b'2', b'0', b'0', b')']),
            ],
        );
        let decoded = decode_basic_program(&prg, Addr(0x0401), 0, prg.len(), BasicDialect::V4)
            .expect("decode PET BASIC V4.0 program");
        assert_eq!(decoded.lines.len(), 4);
        assert_eq!(decoded.lines[0].text, "10 DIRECTORYD0");
        assert_eq!(decoded.lines[1].text, "20 DOPEN#2,\"TEST\"");
        assert_eq!(decoded.lines[2].text, "30 DCLOSE#2");
        assert_eq!(decoded.lines[3].text, "40 SYS(1200)");
        assert_eq!(decoded.first_sys_target, Some(Addr(1200)));
        assert_eq!(
            BasicDialect::for_system(&System::Pet40),
            Some(BasicDialect::V4)
        );
    }

    #[test]
    fn test_all_v70_tokens_and_multiline_program() {
        // 1. All single-byte V7.0 tokens ($CC..=$FD except $CE which is a prefix)
        for byte in 0xCC..=0xFD_u8 {
            if byte == 0xCE {
                continue;
            }
            let expected = BASIC_V35_TOKENS[(byte - 0xCC) as usize];
            assert_eq!(
                detokenize_basic_line(10, &[byte], BasicDialect::V7),
                format!("10 {expected}"),
                "BASIC V7.0 single-byte token ${byte:02X}"
            );
        }

        // 2. All $CE two-byte extended function tokens ($02..=$0A)
        let expected_ce: &[(u8, &str)] = &[
            (0x02, "POT"),
            (0x03, "BUMP"),
            (0x04, "PEN"),
            (0x05, "RSPPOS"),
            (0x06, "RSPRITE"),
            (0x07, "RSPCOLOR"),
            (0x08, "XOR"),
            (0x09, "RWINDOW"),
            (0x0A, "POINTER"),
        ];
        for &(sub, kw) in expected_ce {
            assert_eq!(
                detokenize_basic_line(10, &[0xCE, sub], BasicDialect::V7),
                format!("10 {kw}"),
                "BASIC V7.0 $CE ${sub:02X}"
            );
        }

        // 3. All $FE two-byte extended statement tokens ($02..=$26 with gaps at $20, $22)
        let expected_fe: &[(u8, &str)] = &[
            (0x02, "BANK"),
            (0x03, "FILTER"),
            (0x04, "PLAY"),
            (0x05, "TEMPO"),
            (0x06, "MOVSPR"),
            (0x07, "SPRITE"),
            (0x08, "SPRCOLOR"),
            (0x09, "RREG"),
            (0x0A, "ENVELOPE"),
            (0x0B, "SLEEP"),
            (0x0C, "CATALOG"),
            (0x0D, "DOPEN"),
            (0x0E, "APPEND"),
            (0x0F, "DCLOSE"),
            (0x10, "BSAVE"),
            (0x11, "BLOAD"),
            (0x12, "RECORD"),
            (0x13, "CONCAT"),
            (0x14, "DVERIFY"),
            (0x15, "DCLEAR"),
            (0x16, "SPRSAV"),
            (0x17, "COLLISION"),
            (0x18, "BEGIN"),
            (0x19, "BEND"),
            (0x1A, "WINDOW"),
            (0x1B, "BOOT"),
            (0x1C, "WIDTH"),
            (0x1D, "SPRDEF"),
            (0x1E, "QUIT"),
            (0x1F, "STASH"),
            (0x21, "FETCH"),
            (0x23, "SWAP"),
            (0x24, "OFF"),
            (0x25, "FAST"),
            (0x26, "SLOW"),
        ];
        for &(sub, kw) in expected_fe {
            assert_eq!(
                detokenize_basic_line(10, &[0xFE, sub], BasicDialect::V7),
                format!("10 {kw}"),
                "BASIC V7.0 $FE ${sub:02X}"
            );
        }

        // 4. Prefix edge cases: unused gaps ($FE $20, $FE $22), truncated trailing prefix, and
        //    quoted $FE/$CE must NOT expand into V7 keywords.
        assert_eq!(
            detokenize_basic_line(10, &[0xFE, 0x20, b'X'], BasicDialect::V7),
            "10 {$FE} X",
            "unused $FE $20 gap falls back without consuming the following byte"
        );
        assert_eq!(
            detokenize_basic_line(10, &[0xFE, 0x22], BasicDialect::V7),
            "10 {$FE}\"",
            "unused $FE $22 gap falls back cleanly"
        );
        assert_eq!(
            detokenize_basic_line(10, &[0xCE], BasicDialect::V7),
            "10 {$CE}",
            "lone trailing $CE does not decode as V3.5 RLUM"
        );
        assert_eq!(
            detokenize_basic_line(10, &[0xFE], BasicDialect::V7),
            "10 {$FE}",
            "lone trailing $FE does not panic"
        );
        assert_eq!(
            detokenize_basic_line(10, &[0x99, b'"', 0xFE, 0x02, b'"'], BasicDialect::V7),
            "10 PRINT\"{$FE}{$02}\"",
            "quotes must suppress V7 two-byte prefix expansion"
        );

        // 5. Multi-line C128 BASIC V7.0 program at $1C01
        let prg = build_basic_prg(
            0x1C01,
            &[
                (10, &[0xFE, 0x25, b':', 0xDE, b'1', b',', b'1']),
                (
                    20,
                    &[0xFE, 0x02, b'1', b'5', b':', 0xFE, 0x07, b'1', b',', b'1'],
                ),
                (30, &[b'X', 0xB2, 0xCE, 0x05, b'(', b'1', b',', b'0', b')']),
                (40, &[0xFE, 0x26, b':', 0x9E, b' ', b'7', b'4', b'0', b'0']),
            ],
        );
        let decoded = decode_basic_program(&prg, Addr(0x1C01), 0, prg.len(), BasicDialect::V7)
            .expect("decode C128 BASIC V7.0 program");
        assert_eq!(decoded.lines.len(), 4);
        assert_eq!(decoded.lines[0].text, "10 FAST:GRAPHIC1,1");
        assert_eq!(decoded.lines[1].text, "20 BANK15:SPRITE1,1");
        assert_eq!(decoded.lines[2].text, "30 X=RSPPOS(1,0)");
        assert_eq!(decoded.lines[3].text, "40 SLOW:SYS 7400");
        assert_eq!(decoded.first_sys_target, Some(Addr(7400)));
        assert_eq!(
            BasicDialect::for_system(&System::C128),
            Some(BasicDialect::V7)
        );
    }

    #[test]
    fn test_basic_dialect_system_mapping() {
        assert_eq!(
            BasicDialect::for_system(&System::C64),
            Some(BasicDialect::V2)
        );
        assert_eq!(
            BasicDialect::for_system(&System::Vic20),
            Some(BasicDialect::V2)
        );
        assert_eq!(
            BasicDialect::for_system(&System::Pet20),
            Some(BasicDialect::V2)
        );
        assert_eq!(
            BasicDialect::for_system(&System::Plus4),
            Some(BasicDialect::V35)
        );
        assert_eq!(
            BasicDialect::for_system(&System::C16),
            Some(BasicDialect::V35)
        );
        assert_eq!(
            BasicDialect::for_system(&System::Pet40),
            Some(BasicDialect::V4)
        );
        assert_eq!(
            BasicDialect::for_system(&System::C128),
            Some(BasicDialect::V7)
        );
        assert_eq!(BasicDialect::for_system(&System::C1541), None);
        assert_eq!(BasicDialect::for_system(&System::C1571), None);
        assert_eq!(BasicDialect::for_system(&System::C1581), None);
    }

    /// Builds a valid tokenized Commodore BASIC PRG image (without 2-byte load header)
    /// starting at `origin` with accurate next-line pointers and a `$00 $00` terminator.
    fn build_basic_prg(origin: u16, lines: &[(u16, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut addr = origin;
        for &(line_num, body) in lines {
            let line_len = 2 + 2 + body.len() + 1;
            let next_addr = addr.wrapping_add(line_len as u16);
            out.extend_from_slice(&next_addr.to_le_bytes());
            out.extend_from_slice(&line_num.to_le_bytes());
            out.extend_from_slice(body);
            out.push(0x00);
            addr = next_addr;
        }
        out.extend_from_slice(&[0x00, 0x00]);
        out
    }

    #[test]
    fn test_decode_basic_rejects_non_basic_garbage() {
        let garbage = [0xA9, 0x00, 0x8D, 0x20, 0xD0, 0x60];
        assert!(
            decode_basic_program(&garbage, Addr(0x1000), 0, garbage.len(), BasicDialect::V2)
                .is_err()
        );

        // Regression test: first two bytes look like a plausible next_ptr (+15), no `$00` at
        // offset 14, and an embedded `$00` at offset 5 (`LDA #$00`) NOT followed by `$00 $00`.
        let fake_ptr = [
            0x10, 0x08, 0x00, 0x00, 0xA9, 0x00, 0x8D, 0x20, 0xD0, 0x60, 0xEA, 0xEA, 0xEA, 0xEA,
            0xEA, 0xEA,
        ];
        assert!(
            decode_basic_program(&fake_ptr, Addr(0x0801), 0, fake_ptr.len(), BasicDialect::V2)
                .is_err(),
            "fallback branch must reject non-BASIC bytes when not followed by $00 $00"
        );
    }

    #[test]
    fn test_extract_sys_targets_handles_quotes_rem_data_and_multi_sys() {
        // 10 PRINT "{YEL}2061" -> $9E inside quotes must NOT yield a SYS target!
        let quoted_yel = [0x99, b'"', 0x9E, b'2', b'0', b'6', b'1', b'"'];
        assert_eq!(extract_sys_targets(&quoted_yel), Vec::<Addr>::new());

        // 20 PRINT "{YEL}HI":SYS A:SYS 2061:SYS 2048+32 -> skips quoted $9E and dynamic `SYS A`,
        //    collects both 2061 and 2080!
        let mixed = [
            0x99, b'"', 0x9E, b'H', b'I', b'"', b':', 0x9E, b' ', b'A', b':', 0x9E, b' ', b'2',
            b'0', b'6', b'1', b':', 0x9E, b' ', b'2', b'0', b'4', b'8', 0xAA, b'3', b'2',
        ];
        assert_eq!(extract_sys_targets(&mixed), vec![Addr(2061), Addr(2080)]);

        // 30 REM SYS 9999 -> REM ignores rest of line for execution
        let rem_sys = [0x8F, b' ', 0x9E, b' ', b'9', b'9', b'9', b'9'];
        assert_eq!(extract_sys_targets(&rem_sys), Vec::<Addr>::new());

        // 40 DATA 1,SYS 9999:SYS 4096 -> ignores DATA payload, executes after `:`
        let data_then_sys = [
            0x83, b' ', b'1', b',', 0x9E, b'9', b'9', b'9', b'9', b':', 0x9E, b'4', b'0', b'9',
            b'6',
        ];
        assert_eq!(extract_sys_targets(&data_then_sys), vec![Addr(4096)]);
    }

    #[test]
    fn test_decode_basic_rejects_ffff_wraparound_and_custom_system() {
        // Line starting at $FFFC wrapping next_ptr to $0006 must be rejected.
        let wrap = [0x06, 0x00, 0x0A, 0x00, 0x80, 0x00, 0x00, 0x00];
        assert!(
            decode_basic_program(&wrap, Addr(0xFFFC), 0, wrap.len(), BasicDialect::V2).is_err()
        );

        assert_eq!(
            BasicDialect::for_system(&System::Custom("Atari 8-bit".into())),
            None
        );

        // PETSCII `$5C` (`£`) and `$7B` (escaped as `{$7B}` to avoid `{CLR}` tag collisions).
        assert_eq!(
            detokenize_basic_line(10, &[0x99, b'"', 0x5C, 0x7B, b'"'], BasicDialect::V2),
            "10 PRINT\"£{$7B}\""
        );
    }
}
