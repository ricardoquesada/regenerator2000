//! Shared file-listing, checksum, entropy, and Commodore character-encoding utilities.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `data` to `path` via a sibling temporary file and atomic rename.
///
/// # Errors
///
/// Returns an [`io::Error`] if the temporary file cannot be created or written,
/// or if renaming the temporary file to `path` fails.
pub(crate) fn write_file_atomically(path: &Path, data: &[u8]) -> io::Result<()> {
    static ATOMIC_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    const MAX_TEMP_ATTEMPTS: usize = 64;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("temp");
    let process_id = process::id();

    for _ in 0..MAX_TEMP_ATTEMPTS {
        let sequence = ATOMIC_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(".{file_name}.{process_id}.{sequence}.tmp"));
        let file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };

        // Close the file handle before `fs::rename` (required on Windows).
        let write_result = {
            let mut writer = file;
            writer.write_all(data).and_then(|()| writer.flush())
        };
        if let Err(e) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(e);
        }

        if let Err(e) = fs::rename(&temp_path, path) {
            let _ = fs::remove_file(&temp_path);
            return Err(e);
        }

        return Ok(());
    }

    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "exhausted temporary filename slots for atomic write",
    ))
}

/// Lists directories and files in `dir` that match `extensions` (case-insensitive).
///
/// Sorts directories before files, and sorts entries within each group by file name.
#[must_use]
pub fn list_files(dir: &Path, extensions: &[String]) -> Vec<PathBuf> {
    let mut entries_with_kind = Vec::new();

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_dir = path.is_dir();
            if is_dir
                || (path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))))
            {
                entries_with_kind.push((is_dir, path));
            }
        }
    }

    // Sort directories first using cached metadata so concurrent filesystem changes
    // cannot violate strict weak ordering during `sort_by`, then sort by file name.
    entries_with_kind.sort_by(|(a_dir, a), (b_dir, b)| {
        b_dir
            .cmp(a_dir)
            .then_with(|| a.file_name().cmp(&b.file_name()))
    });

    entries_with_kind
        .into_iter()
        .map(|(_, path)| path)
        .collect()
}

/// Computes the Shannon entropy of `data` in bits per byte (`0.0` to `8.0`).
#[must_use]
pub fn calculate_entropy(data: &[u8]) -> f32 {
    if data.is_empty() {
        return 0.0;
    }

    let mut counts = [0usize; 256];
    for &byte in data {
        counts[byte as usize] += 1;
    }

    let len = data.len() as f32;
    let mut entropy = 0.0;

    for count in counts {
        if count > 0 {
            let p = count as f32 / len;
            entropy -= p * p.log2();
        }
    }

    entropy
}

/// Computes the IEEE 802.3 CRC-32 checksum of `data`.
#[must_use]
pub fn calculate_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Converts a Commodore screen code byte to its equivalent PETSCII code.
///
/// Strips the reverse-video bit (bit 7) so reverse characters map to their base glyphs.
#[must_use]
pub fn screencode_to_petscii(byte: u8) -> u8 {
    let b = byte & 0x7F;
    match b {
        0x00..=0x1F => b + 0x40, // @ABC... -> 0x40..=0x5F
        0x20..=0x3F => b,        //  !"#... -> 0x20..=0x3F
        0x40..=0x5F => b + 0x20, // ─♠│... -> 0x60..=0x7F
        0x60..=0x7F => b + 0x40, //  ▌▄▔... -> 0xA0..=0xBF
        _ => b,
    }
}

/// Character set shift mode used by [`petscii_to_unicode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PetsciiCharset {
    /// Standard uppercase + PETSCII graphics mode.
    Unshifted,
    /// Shifted lowercase + uppercase mode.
    Shifted,
}

/// Converts a PETSCII byte to its Unicode representation for the selected character set mode.
#[must_use]
pub fn petscii_to_unicode(byte: u8, charset: PetsciiCharset) -> char {
    let (unshifted_char, shifted_char) = PETSCII_MAP[byte as usize];
    match charset {
        PetsciiCharset::Shifted => shifted_char,
        PetsciiCharset::Unshifted => unshifted_char,
    }
}

// Mapping table of `(unshifted, shifted)` Unicode characters indexed by PETSCII byte.
// Control codes (`0x00..=0x1F` and `0x80..=0x9F`) map to `.`.
static PETSCII_MAP: [(char, char); 256] = [
    // $00 - $0F
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    // $10 - $1F
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    // $20 - $2F
    (' ', ' '),
    ('!', '!'),
    ('"', '"'),
    ('#', '#'),
    ('$', '$'),
    ('%', '%'),
    ('&', '&'),
    ('\'', '\''),
    ('(', '('),
    (')', ')'),
    ('*', '*'),
    ('+', '+'),
    (',', ','),
    ('-', '-'),
    ('.', '.'),
    ('/', '/'),
    // $30 - $3F
    ('0', '0'),
    ('1', '1'),
    ('2', '2'),
    ('3', '3'),
    ('4', '4'),
    ('5', '5'),
    ('6', '6'),
    ('7', '7'),
    ('8', '8'),
    ('9', '9'),
    (':', ':'),
    (';', ';'),
    ('<', '<'),
    ('=', '='),
    ('>', '>'),
    ('?', '?'),
    // $40 - $4F
    ('@', '@'),
    ('A', 'a'),
    ('B', 'b'),
    ('C', 'c'),
    ('D', 'd'),
    ('E', 'e'),
    ('F', 'f'),
    ('G', 'g'),
    ('H', 'h'),
    ('I', 'i'),
    ('J', 'j'),
    ('K', 'k'),
    ('L', 'l'),
    ('M', 'm'),
    ('N', 'n'),
    ('O', 'o'),
    // $50 - $5F
    ('P', 'p'),
    ('Q', 'q'),
    ('R', 'r'),
    ('S', 's'),
    ('T', 't'),
    ('U', 'u'),
    ('V', 'v'),
    ('W', 'w'),
    ('X', 'x'),
    ('Y', 'y'),
    ('Z', 'z'),
    ('[', '['),
    ('£', '£'),
    (']', ']'),
    ('↑', '↑'),
    ('←', '←'),
    // $60 - $6F
    ('─', '─'),
    ('♠', 'A'),
    ('│', 'B'),
    ('─', 'C'),
    ('.', 'D'),
    ('.', 'E'),
    ('.', 'F'),
    ('.', 'G'),
    ('.', 'H'),
    ('╮', 'I'),
    ('╰', 'J'),
    ('╯', 'K'),
    ('.', 'L'),
    ('╲', 'M'),
    ('╱', 'N'),
    ('.', 'O'),
    // $70 - $7F
    ('.', 'P'),
    ('●', 'Q'),
    ('.', 'R'),
    ('♥', 'S'),
    ('.', 'T'),
    ('╭', 'U'),
    ('╳', 'V'),
    ('○', 'W'),
    ('♣', 'X'),
    ('.', 'Y'),
    ('♦', 'Z'),
    ('┼', '┼'),
    ('|', '|'),
    ('│', '│'),
    ('π', '▒'),
    ('◥', '.'),
    // $80 - $8F
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    // $90 - $9F
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    // $A0 - $AF
    (' ', ' '),
    ('▌', '▌'),
    ('▄', '▄'),
    ('▔', '▔'),
    (' ', ' '),
    ('▏', '▏'),
    ('▒', '▒'),
    ('▕', '▕'),
    ('.', '.'),
    ('◤', '◤'),
    ('.', '.'),
    ('├', '├'),
    ('▗', '▗'),
    ('└', '└'),
    ('┐', '┐'),
    ('▂', '▂'),
    // $B0 - $BF
    ('┌', '┌'),
    ('┴', '┴'),
    ('┬', '┬'),
    ('┤', '┤'),
    ('▎', '▎'),
    ('▍', '▍'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('▃', '▃'),
    ('✓', '✓'),
    ('▖', '▖'),
    ('▝', '▝'),
    ('┘', '┘'),
    ('▘', '▘'),
    ('▚', '▚'),
    // $C0 - $CF
    ('─', '─'),
    ('♠', 'A'),
    ('│', 'B'),
    ('─', 'C'),
    ('.', 'D'),
    ('.', 'E'),
    ('.', 'F'),
    ('.', 'G'),
    ('.', 'H'),
    ('╮', 'I'),
    ('╰', 'J'),
    ('╯', 'K'),
    ('.', 'L'),
    ('╲', 'M'),
    ('╱', 'N'),
    ('.', 'O'),
    // $D0 - $DF
    ('.', 'P'),
    ('●', 'Q'),
    ('.', 'R'),
    ('♥', 'S'),
    ('.', 'T'),
    ('╭', 'U'),
    ('╳', 'V'),
    ('○', 'W'),
    ('♣', 'X'),
    ('.', 'Y'),
    ('♦', 'Z'),
    ('┼', '┼'),
    ('|', '|'),
    ('│', '│'),
    ('π', '▒'),
    ('◥', '.'),
    // $E0 - $EF
    (' ', ' '),
    ('▌', '▌'),
    ('▄', '▄'),
    ('▔', '▔'),
    (' ', ' '),
    ('▏', '▏'),
    ('▒', '▒'),
    ('▕', '▕'),
    ('.', '.'),
    ('◤', '◤'),
    ('.', '.'),
    ('├', '├'),
    ('▗', '▗'),
    ('└', '└'),
    ('┐', '┐'),
    ('▂', '▂'),
    // $F0 - $FF
    ('┌', '┌'),
    ('┴', '┴'),
    ('┬', '┬'),
    ('┤', '┤'),
    ('▎', '▎'),
    ('▍', '▍'),
    ('.', '.'),
    ('.', '.'),
    ('.', '.'),
    ('▃', '▃'),
    ('✓', '✓'),
    ('▖', '▖'),
    ('▝', '▝'),
    ('┘', '┘'),
    ('▘', '▘'),
    ('π', '▒'),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::process;

    #[test]
    fn test_petscii_to_unicode_alphanumeric() {
        // Unshifted: 0x41 is 'A'
        assert_eq!(petscii_to_unicode(0x41, PetsciiCharset::Unshifted), 'A');
        assert_eq!(petscii_to_unicode(0x5A, PetsciiCharset::Unshifted), 'Z');

        // Shifted: 0x41 is 'a'
        assert_eq!(petscii_to_unicode(0x41, PetsciiCharset::Shifted), 'a');
        assert_eq!(petscii_to_unicode(0x5A, PetsciiCharset::Shifted), 'z');

        assert_eq!(petscii_to_unicode(0x30, PetsciiCharset::Unshifted), '0');
        assert_eq!(petscii_to_unicode(0x39, PetsciiCharset::Unshifted), '9');
    }

    #[test]
    fn test_petscii_to_unicode_graphics() {
        // 0x61: Unshifted ♠ (Spade), Shifted 'A'
        assert_eq!(petscii_to_unicode(0x61, PetsciiCharset::Unshifted), '♠');
        assert_eq!(petscii_to_unicode(0x61, PetsciiCharset::Shifted), 'A');

        // 0x60: ─
        assert_eq!(petscii_to_unicode(0x60, PetsciiCharset::Unshifted), '─');

        // 0x5E: ↑
        assert_eq!(petscii_to_unicode(0x5E, PetsciiCharset::Unshifted), '↑');
    }

    #[test]
    fn test_petscii_to_unicode_control() {
        assert_eq!(petscii_to_unicode(0x00, PetsciiCharset::Unshifted), '.');
        assert_eq!(petscii_to_unicode(0x00, PetsciiCharset::Shifted), '.');
    }

    #[test]
    fn test_petscii_to_unicode_upper_range() {
        // 0xA0: Space
        assert_eq!(petscii_to_unicode(0xA0, PetsciiCharset::Unshifted), ' ');
        // 0xFF: π / ▒
        assert_eq!(petscii_to_unicode(0xFF, PetsciiCharset::Unshifted), 'π');
        assert_eq!(petscii_to_unicode(0xFF, PetsciiCharset::Shifted), '▒');
    }

    #[test]
    fn test_calculate_entropy() {
        // Empty
        assert_eq!(calculate_entropy(&[]), 0.0);

        // Zero entropy (all same bytes)
        let data = vec![0; 100];
        assert_eq!(calculate_entropy(&data), 0.0);

        // Max entropy (uniform distribution)
        // For 256 bytes, max entropy is 8.0
        let mut data = Vec::with_capacity(256);
        for i in 0..=255 {
            data.push(i as u8);
        }
        assert!((calculate_entropy(&data) - 8.0).abs() < 0.001);

        // 2 distinct values, equal probability -> 1 bit
        let data = vec![0, 0, 1, 1];
        assert!((calculate_entropy(&data) - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_screencode_to_petscii_normal_and_reverse() {
        // Normal screen codes: 0x00 ('@'), 0x01 ('A'), 0x04 ('D'), 0x20 (' ')
        assert_eq!(screencode_to_petscii(0x00), 0x40);
        assert_eq!(screencode_to_petscii(0x01), 0x41);
        assert_eq!(screencode_to_petscii(0x04), 0x44);
        assert_eq!(screencode_to_petscii(0x20), 0x20);

        // Reverse-video screen codes (bit 7 set) must map to the same base PETSCII codes
        // so that unshifted mode renders 'D' instead of '.' (0xC4).
        for sc in 0u8..=0x7F {
            assert_eq!(screencode_to_petscii(sc | 0x80), screencode_to_petscii(sc));
        }
        assert_eq!(
            petscii_to_unicode(screencode_to_petscii(0x84), PetsciiCharset::Unshifted),
            'D'
        );
    }

    #[test]
    fn test_calculate_crc32_standard_check_value() {
        assert_eq!(calculate_crc32(b""), 0x0000_0000);
        assert_eq!(calculate_crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn test_list_files_sorts_dirs_first_and_filters_case_insensitively() {
        let temp_dir = env::temp_dir().join(format!("r2000_utils_test_{}", process::id()));
        let sub_dir = temp_dir.join("zeta_dir");
        fs::create_dir_all(&sub_dir).expect("temp test subdir should be created");
        fs::write(temp_dir.join("b.PRG"), [0u8]).expect("temp b.PRG fixture should write");
        fs::write(temp_dir.join("a.prg"), [0u8]).expect("temp a.prg fixture should write");
        fs::write(temp_dir.join("ignore.txt"), [0u8])
            .expect("temp ignore.txt fixture should write");

        let listed = list_files(&temp_dir, &["prg".to_string()]);
        let names: Vec<_> = listed
            .iter()
            .map(|p| {
                p.file_name()
                    .expect("file path should have filename")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["zeta_dir", "a.prg", "b.PRG"]);

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
