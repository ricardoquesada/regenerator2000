//! Tests for the `unp64` parser and invocation helpers.
//!
//! Console captures use real `unp64` v2.42 output shapes (lower-case hex,
//! `\r` progress, and `-v` diagnostics).

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::iter;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use super::*;
use crate::unp64::parse::{
    PackerLine, ParseError, SavedLine, cross_check, derive_saved_payload, interpret_run,
    parse_console, parse_version_banner,
};
use crate::unp64::{
    ProbeOutput, Unp64Error, binary_candidates, interpret_version_probe, tmp_output_path,
    unp64_args,
};

/// `unp64` v2.42 output on `c64_traveller.tiny_crunch.prg`.
const TRAVELLER: &str = "\nTinyCrunch v1.0/ChristopherJam, unpacker=$010e\n\
                         Entry point: $080d\n\
                         pass1, find unpacker: $010e\n\
                         pass2, return to mem: $0911\n\
                         saved $0801-$fffd as /tmp/out.prg\n";

/// A run that stopped early: no `saved` line, even though `unp64` exits 0.
const MAX_ITERATIONS: &str = "\nExomizer, unpacker=$0134\n\
                              Entry point: $080d\n\
                              pass1, find unpacker: $0134\n\
                              pass2, return to mem: \n\
                              Max Iterations 0x01000000 Reached, quitting...\n";

/// The no-argument usage banner.
const BANNER: &str = "\nUNP64 v2.42 - Generic C64 prg unpacker - (C)2008-2026 iAN CooG [May 11 2026]\n\
                      Based on Exomizer 2.0b7 sources by Magnus Lind.\n\
                      usage: UNP64 <packed.prg>{[,|@]Addr} [-parameters]\n";

/// Parses the entry of a console capture with the given `pass2` tail.
fn pass2_entry(tail: &str) -> Option<Unp64Entry> {
    parse_console(&format!("Entry point: $080d\npass2, return to mem: {tail}")).entry
}

/// Builds a PRG with `load_addr` followed by `len` payload bytes.
fn prg(load_addr: u16, len: usize) -> Vec<u8> {
    let mut bytes = load_addr.to_le_bytes().to_vec();
    bytes.extend(iter::repeat_n(0xEA, len));
    bytes
}

#[test]
fn parse_saved_line_basic() {
    assert_eq!(
        parse_console(TRAVELLER).saved,
        Some(SavedLine {
            start: 0x0801,
            end: 0xFFFD
        })
    );
}

#[test]
fn parse_saved_line_lowercase_hex() {
    let console = parse_console("saved $c0de-$e7ff as /tmp/x.prg\n");
    assert_eq!(
        console.saved,
        Some(SavedLine {
            start: 0xC0DE,
            end: 0xE7FF
        })
    );
}

/// `unp64` prints `$ffff` via `(EndAdr - 1) & $FFFF` when `EndAdr = $10000`.
#[test]
fn parse_saved_line_end_ffff() {
    assert_eq!(
        parse_console("saved $0800-$ffff as out\n").saved,
        Some(SavedLine {
            start: 0x0800,
            end: 0xFFFF
        })
    );
}

/// Progress output uses bare `\r`, which must split lines too.
#[test]
fn parse_splits_on_carriage_return_and_newline() {
    let text = "Exomizer, unpacker=$0134\rpass2, return to mem: $0810\rsaved $0810-$fff9 as o\r";
    let console = parse_console(text);
    assert_eq!(console.entry, Some(Unp64Entry::Address(0x0810)));
    assert_eq!(
        console.saved,
        Some(SavedLine {
            start: 0x0810,
            end: 0xFFF9
        })
    );
    assert_eq!(
        console.packer.map(|packer| packer.name),
        Some("Exomizer".to_string())
    );
}

#[test]
fn parse_crlf_line_endings() {
    let console = parse_console(&TRAVELLER.replace('\n', "\r\n"));
    assert_eq!(console, parse_console(TRAVELLER));
    assert_eq!(console.entry, Some(Unp64Entry::Address(0x0911)));
}

/// Without a `saved` line the run fails regardless of the exit code, and
/// the diagnostic becomes the failure reason.
#[test]
fn parse_without_saved_line_is_unp64_failure() {
    let console = parse_console(MAX_ITERATIONS);
    assert_eq!(console.saved, None);
    assert_eq!(
        interpret_run(&console, None),
        Ok(Unp64Outcome::Failed {
            reason: "Max Iterations 0x01000000 Reached, quitting...".to_string(),
            missing_opcode: false,
        })
    );
    // The parser sets `missing_opcode` for the classifier, and a run with no
    // diagnostic still fails with a fixed reason.
    let opcode = parse_console("unimplemented opcode $02 @ $0812\n");
    assert!(opcode.missing_opcode);
    assert!(matches!(
        interpret_run(&opcode, None),
        Ok(Unp64Outcome::Failed { missing_opcode: true, reason }) if reason.contains("$0812")
    ));
    assert!(matches!(
        interpret_run(&parse_console("Entry point: $080d\n"), None),
        Ok(Unp64Outcome::Failed { missing_opcode: false, reason }) if reason.contains("saved")
    ));
}

#[test]
fn parse_pass2_plain_address() {
    assert_eq!(pass2_entry("$0911\n"), Some(Unp64Entry::Address(0x0911)));
}

#[test]
fn parse_pass2_basic_run_with_sys() {
    assert_eq!(
        pass2_entry("($a7ae)->$080d\n"),
        Some(Unp64Entry::Address(0x080D))
    );
}

#[test]
fn parse_pass2_run_without_sys() {
    assert_eq!(pass2_entry("($a7ae)->RUN\n"), Some(Unp64Entry::BasicRun));
}

#[test]
fn parse_pass2_new_basic_start_run() {
    assert_eq!(
        pass2_entry("($a7ae)->(new basic start $1001)->RUN\n"),
        Some(Unp64Entry::BasicRun)
    );
}

/// In verbose mode a `forced` diagnostic appears between the marker and the value.
#[test]
fn parse_pass2_forced_run() {
    assert_eq!(
        pass2_entry("\n$a7b1 -> forced RUN\n($a7ae)->$080d\n"),
        Some(Unp64Entry::Address(0x080D))
    );
    assert_eq!(
        pass2_entry("\rMonitored end pointer $00ae+$00af -> $c000\n$2000\n"),
        Some(Unp64Entry::Address(0x2000))
    );
}

#[test]
fn parse_pass2_missing_is_none() {
    assert_eq!(parse_console("saved $0801-$0810 as x\n").entry, None);
    assert_eq!(parse_console(MAX_ITERATIONS).entry, None);
}

#[test]
fn parse_packer_name_and_unpacker_address() {
    assert_eq!(
        parse_console(TRAVELLER).packer,
        Some(PackerLine {
            name: "TinyCrunch v1.0/ChristopherJam".to_string(),
            unpacker: 0x010E,
        })
    );
    // The parser preserves commas inside the name and splits on the last comma.
    assert_eq!(
        parse_console("Dali v0.3.3 / fast, beta, unpacker=$0003\n")
            .packer
            .map(|packer| (packer.name, packer.unpacker)),
        Some(("Dali v0.3.3 / fast, beta".to_string(), 0x0003))
    );
}

#[test]
fn parse_version_banner_gives_version() {
    assert_eq!(parse_version_banner(BANNER), Ok("2.42".to_string()));
    assert_eq!(
        parse_version_banner("usage: something else\n"),
        Err(ParseError::MissingBanner)
    );
    assert_eq!(
        parse_version_banner("UNP64 vX - broken\n"),
        Err(ParseError::MissingBanner)
    );
}

/// The output file determines the start, length, and bytes.
#[test]
fn derive_from_output_file() {
    let saved = derive_saved_payload(&prg(0x0801, 16))
        .expect("valid output PRG should derive saved payload");
    assert_eq!(saved.range, range(0x0801, 0x0810));
    assert_eq!(saved.payload, vec![0xEA; 16]);
}

#[test]
fn derive_from_output_file_wrap_to_ffff() {
    let saved = derive_saved_payload(&prg(0x0800, 0xF800))
        .expect("wrapping 64KiB output PRG should derive saved payload");
    assert_eq!(saved.range, range(0x0800, 0xFFFF));
    assert_eq!(saved.range.len(), 63_488);
}

#[test]
fn derive_from_output_file_too_short_is_error() {
    for bytes in [vec![], vec![0x01], vec![0x01, 0x08]] {
        assert_eq!(
            derive_saved_payload(&bytes),
            Err(ParseError::OutputTooShort { len: bytes.len() }),
            "{bytes:?}"
        );
    }
}

#[test]
fn derive_payload_exceeding_address_space_is_error() {
    assert_eq!(
        derive_saved_payload(&prg(0xFF00, 257)),
        Err(ParseError::OutputExceedsAddressSpace {
            start: 0xFF00,
            len: 257
        })
    );
}

/// The `saved` line must match the file, and a saved run requires both the
/// file and an entry.
#[test]
fn cross_check_saved_line_against_file() {
    let printed = SavedLine {
        start: 0x0801,
        end: 0x0810,
    };
    assert_eq!(cross_check(printed, range(0x0801, 0x0810)), Ok(()));
    assert_eq!(
        cross_check(printed, range(0x0801, 0x0811)),
        Err(ParseError::SavedLineMismatch {
            printed,
            derived: range(0x0801, 0x0811)
        })
    );

    let console = parse_console("pass2, return to mem: $080d\nsaved $0801-$0810 as x\n");
    assert!(matches!(
        interpret_run(&console, Some(&prg(0x0801, 16))),
        Ok(Unp64Outcome::Saved {
            entry: Unp64Entry::Address(0x080D),
            ..
        })
    ));
    assert_eq!(
        interpret_run(&console, Some(&prg(0x0801, 17))),
        Err(ParseError::SavedLineMismatch {
            printed,
            derived: range(0x0801, 0x0811)
        })
    );
    assert_eq!(
        interpret_run(&console, None),
        Err(ParseError::MissingOutputFile)
    );
    let no_entry = parse_console("saved $0801-$0810 as x\n");
    assert_eq!(
        interpret_run(&no_entry, Some(&prg(0x0801, 16))),
        Err(ParseError::MissingPass2Entry)
    );
}

/// An explicit `UNP64` variable is the only candidate when present. Otherwise
/// the tool checks `PATH` and `~/.local/bin` without hardcoded user paths.
#[test]
fn unp64_binary_candidates_have_no_hardcoded_user_paths() {
    assert_eq!(
        binary_candidates(
            Some(OsString::from("/opt/unp64")),
            Some(OsString::from("/home/a"))
        ),
        vec![PathBuf::from("/opt/unp64")]
    );
    assert_eq!(
        binary_candidates(None, Some(OsString::from("/home/a"))),
        vec![
            PathBuf::from("unp64"),
            PathBuf::from("/home/a/.local/bin/unp64")
        ]
    );
    assert_eq!(
        binary_candidates(Some(OsString::new()), None),
        vec![PathBuf::from("unp64")]
    );
    let home = "/nonexistent-home-for-test";
    let mentions_foreign_home = binary_candidates(None, Some(OsString::from(home)))
        .iter()
        .any(|candidate| {
            let text = candidate.to_string_lossy();
            text.contains("/Users/") || (text.starts_with('/') && !text.starts_with(home))
        });
    assert!(!mentions_foreign_home);
}

#[test]
fn tmp_output_path_is_unique_per_case() {
    let dir = Path::new("/tmp");
    let paths: BTreeSet<PathBuf> = (0..64)
        .map(|index| tmp_output_path(dir, 4242, index))
        .collect();
    assert_eq!(paths.len(), 64);
    assert!(paths.iter().all(|path| path.parent() == Some(dir)));
    assert_ne!(tmp_output_path(dir, 1, 0), tmp_output_path(dir, 2, 0));
    assert_eq!(
        tmp_output_path(dir, 42, 7),
        PathBuf::from("/tmp/unpacker_compare_all-42-007.prg")
    );
}

/// The command line passes the output path with `-o` so `unp64` does not
/// write next to the fixture.
#[test]
fn unp64_command_line_uses_dash_o() {
    assert_eq!(
        unp64_args(Path::new("/f/in put.prg"), Path::new("/tmp/out.prg")),
        vec![
            OsString::from("/f/in put.prg"),
            OsString::from("-o"),
            OsString::from("/tmp/out.prg")
        ]
    );
}

#[test]
fn unp64_args_prefixes_relative_leading_dash() {
    assert_eq!(
        unp64_args(Path::new("-leading_dash.prg"), Path::new("/tmp/out.prg")),
        vec![
            OsString::from(format!(".{MAIN_SEPARATOR}-leading_dash.prg")),
            OsString::from("-o"),
            OsString::from("/tmp/out.prg")
        ]
    );
    assert_eq!(
        unp64_args(Path::new("normal.prg"), Path::new("/tmp/out.prg")),
        vec![
            OsString::from("normal.prg"),
            OsString::from("-o"),
            OsString::from("/tmp/out.prg")
        ]
    );
}

/// A non-zero exit with a banner is a normal probe result, whereas a missing
/// banner or a spawn error is a tool failure.
#[test]
fn version_probe_nonzero_exit_is_not_tool_failure() {
    let program = Path::new("unp64");
    let probe = |exit_code, text: &str| {
        Ok(ProbeOutput {
            exit_code,
            text: text.to_string(),
        })
    };
    assert_eq!(
        interpret_version_probe(program, probe(Some(1), BANNER)),
        Ok("2.42".to_string())
    );
    assert_eq!(
        interpret_version_probe(program, probe(Some(0), BANNER)),
        Ok("2.42".to_string())
    );
    assert_eq!(
        interpret_version_probe(program, probe(Some(1), "command not understood\n")),
        Err(Unp64Error::NoBanner {
            program: program.to_path_buf(),
            exit_code: Some(1)
        })
    );
    assert!(matches!(
        interpret_version_probe(
            program,
            Err(io::Error::new(io::ErrorKind::NotFound, "no such file"))
        ),
        Err(Unp64Error::Spawn { message, .. }) if message.contains("no such file")
    ));
}
