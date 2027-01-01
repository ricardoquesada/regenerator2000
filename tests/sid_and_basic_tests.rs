//! Integration tests for real HVSC `.sid` (`PSID` v2/v3/v4 and `RSID` v2/BASIC) fixtures,
//! native Commodore BASIC decoding, and 4-assembler roundtrip export verification.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use regenerator2000_core::exporter::verify_roundtrip;
use regenerator2000_core::parser::basic::BasicDialect;
use regenerator2000_core::parser::sid::{SidClock, SidFormat, SidModel, parse_sid};
use regenerator2000_core::state::{
    Addr, AppState, Assembler, BlockType, EntryAnalysisMode, Location, System,
};
use std::fs;
use std::path::{Path, PathBuf};

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/6502")
        .join(name)
}

fn assert_roundtrip_all_available_assemblers(state: &AppState, label: &str) {
    for &asm in Assembler::all() {
        let res = verify_roundtrip(state, asm);
        if res.is_skipped() {
            continue;
        }
        assert!(
            res.success,
            "{asm} roundtrip failed for {label}: {}",
            res.message
        );
        assert_eq!(res.diff_count, 0, "{asm} diff_count non-zero for {label}");
    }
}

#[test]
fn test_hvsc_psid_v2_load_labels_and_roundtrip() {
    let path = fixture_path("c64_groovin_psid_v2.sid");
    let raw_file = fs::read(&path).expect("read PSID v2 fixture");
    let parsed = parse_sid(&raw_file).expect("parse PSID v2");
    assert_eq!(parsed.format, SidFormat::Psid);
    assert_eq!(parsed.version, 2);
    assert_eq!(parsed.init_address, Some(Addr(0x0FF6)));
    assert_eq!(parsed.play_address, Some(Addr(0x1003)));
    assert_eq!(parsed.clock, SidClock::Pal);
    assert_eq!(parsed.sid1_model, SidModel::Mos8580);
    assert_eq!(parsed.name, "Groovin' on the 64");
    assert_eq!(parsed.author, "Rei8bit");

    let mut state = AppState::new();
    let loaded = state.load_file(&path).expect("load PSID v2 into AppState");
    assert_eq!(state.settings.system, System::C64);
    assert_eq!(loaded.suggested_entry_point, Some(Addr(0x0FF6)));
    assert!(
        state
            .annotations
            .get(Location::Offset(0))
            .and_then(|e| e.user_line_comment.as_deref())
            .is_some_and(|c| c.contains("Groovin' on the 64") && c.contains("Rei8bit"))
    );
    assert!(
        state
            .labels
            .values()
            .flatten()
            .any(|l| l.name == "sid_init"),
        "expected sid_init label"
    );
    assert!(
        state
            .labels
            .values()
            .flatten()
            .any(|l| l.name == "sid_play"),
        "expected sid_play label"
    );
    assert!(
        state.block_types.contains(&BlockType::Code),
        "expected traced Code blocks from init/play vectors"
    );

    assert_roundtrip_all_available_assemblers(&state, "c64_groovin_psid_v2.sid");
}

#[test]
fn test_hvsc_psid_v3_2sid_and_v4_3sid_metadata_and_roundtrip() {
    // 1. PSID v3 (2SID at $D420)
    let p3 = fixture_path("c64_demo_music_2sid_v3.sid");
    let parsed3 = parse_sid(&fs::read(&p3).expect("read v3")).expect("parse PSID v3");
    assert_eq!(parsed3.format, SidFormat::Psid);
    assert_eq!(parsed3.version, 3);
    assert_eq!(parsed3.sid2_address, Some(Addr(0xD420)));
    assert_eq!(parsed3.sid3_address, None);

    let mut state3 = AppState::new();
    state3.load_file(&p3).expect("load PSID v3");
    assert!(
        state3
            .annotations
            .get(Location::Offset(0))
            .and_then(|e| e.user_line_comment.as_deref())
            .is_some_and(|c| c.contains("SID2:     $D420"))
    );
    assert_roundtrip_all_available_assemblers(&state3, "c64_demo_music_2sid_v3.sid");

    // 2. PSID v4 (3SID at $D500 and $D600)
    let p4 = fixture_path("c64_party_bit_3sid_v4.sid");
    let parsed4 = parse_sid(&fs::read(&p4).expect("read v4")).expect("parse PSID v4");
    assert_eq!(parsed4.format, SidFormat::Psid);
    assert_eq!(parsed4.version, 4);
    assert_eq!(parsed4.sid2_address, Some(Addr(0xD500)));
    assert_eq!(parsed4.sid3_address, Some(Addr(0xD600)));

    let mut state4 = AppState::new();
    state4.load_file(&p4).expect("load PSID v4");
    let hdr4 = state4
        .annotations
        .get(Location::Offset(0))
        .and_then(|e| e.user_line_comment.as_deref())
        .expect("v4 header comment");
    assert!(hdr4.contains("SID2:     $D500"), "{hdr4}");
    assert!(hdr4.contains("SID3:     $D600"), "{hdr4}");
    assert_roundtrip_all_available_assemblers(&state4, "c64_party_bit_3sid_v4.sid");
}

#[test]
fn test_hvsc_rsid_v2_and_rsid_basic_with_native_basic_decoder() {
    // 1. RSID v2 (IRQ-driven, play == None)
    let r_path = fixture_path("c64_electronic_downscale_rsid.sid");
    let parsed_r = parse_sid(&fs::read(&r_path).expect("read RSID")).expect("parse RSID v2");
    assert_eq!(parsed_r.format, SidFormat::Rsid);
    assert_eq!(parsed_r.version, 2);
    assert_eq!(parsed_r.init_address, Some(Addr(0x080D)));
    assert_eq!(parsed_r.play_address, None);

    let mut state_r = AppState::new();
    state_r.load_file(&r_path).expect("load RSID v2");
    assert!(
        state_r
            .labels
            .values()
            .flatten()
            .any(|l| l.name == "sid_init")
    );
    assert!(
        !state_r
            .labels
            .values()
            .flatten()
            .any(|l| l.name == "sid_play")
    );
    assert_roundtrip_all_available_assemblers(&state_r, "c64_electronic_downscale_rsid.sid");

    // 2. RSID v2 BASIC tune -> automatically decodes BASIC on load, targets in-binary SYS $0FC0,
    //    preserves BASIC lines across ImportContext confirmation, and roundtrips cleanly!
    let b_path = fixture_path("c64_mad_mummy_rsid_basic.sid");
    let parsed_b =
        parse_sid(&fs::read(&b_path).expect("read RSID BASIC")).expect("parse RSID BASIC");
    assert_eq!(parsed_b.format, SidFormat::Rsid);
    assert!(parsed_b.is_basic_or_playsid);
    assert_eq!(parsed_b.init_address, None);
    assert_eq!(parsed_b.play_address, None);

    let mut state_b = AppState::new();
    let loaded_b = state_b.load_file(&b_path).expect("load RSID BASIC");
    assert_eq!(state_b.origin(), Addr(0x0801));
    assert_eq!(
        loaded_b.cursor_address,
        Some(Addr(0x0801)),
        "RSID BASIC initial cursor should show decoded BASIC at origin"
    );
    assert_eq!(
        loaded_b.suggested_entry_point,
        Some(Addr(0x0FC0)),
        "RSID BASIC should suggest the first in-binary SYS target (Line 100 SYS 4032 = $0FC0)"
    );
    // BASIC program at $0801 is already decoded on load without manual action.
    assert_eq!(state_b.block_types[0..2], [BlockType::Address; 2]);
    assert_eq!(state_b.block_types[2..4], [BlockType::DataWord; 2]);
    assert_eq!(
        state_b
            .annotations
            .get(Location::Offset(0))
            .and_then(|e| e.user_side_comment.as_deref()),
        Some("1 REM TUNE HAS 8 SUBTUNES. TYPE POKE780,X:RUN WITH X BEING A VALUE FROM 0-7")
    );
    // In-binary SYS $0FC0 routine is already disassembled as Code.
    let sys_off = (0x0FC0_u16 - 0x0801_u16) as usize;
    assert_eq!(
        state_b.block_types[sys_off],
        BlockType::Code,
        "in-binary SYS 4032 ($0FC0) must be disassembled as Code"
    );

    // Confirming ImportContextDialog with the suggested entry point must preserve decoded BASIC
    // and label $0FC0 as `start`.
    state_b.apply_import_context(
        System::C64,
        Addr(0x0801),
        Addr(0x0FC0),
        EntryAnalysisMode::AnalyzeAndLabel,
    );
    assert_eq!(state_b.block_types[0..2], [BlockType::Address; 2]);
    assert_eq!(state_b.block_types[2..4], [BlockType::DataWord; 2]);
    assert_eq!(state_b.block_types[sys_off], BlockType::Code);
    assert_roundtrip_all_available_assemblers(&state_b, "c64_mad_mummy_rsid_basic.sid");
}

#[test]
fn test_decode_basic_end_to_end_all_four_dialects_and_roundtrip() {
    fn build_prg_with_rts(origin: u16, lines: &[(u16, &[u8])]) -> (Vec<u8>, Addr) {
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
        let code_addr = addr.wrapping_add(2);
        // Minimal 6502 routine: LDA #$00 / RTS
        out.extend_from_slice(&[0xA9, 0x00, 0x60]);
        (out, Addr(code_addr))
    }

    struct DialectCase {
        name: &'static str,
        system: System,
        expected_dialect: BasicDialect,
        origin: u16,
        line1_body: &'static [u8],
        expected_line1: &'static str,
    }

    let cases = [
        DialectCase {
            name: "C64 BASIC V2.0",
            system: System::C64,
            expected_dialect: BasicDialect::V2,
            origin: 0x0801,
            // 10 PRINT"{CLR}HI":POKE53280,0
            line1_body: &[
                0x99, b'"', 0x93, b'H', b'I', b'"', b':', 0x97, b'5', b'3', b'2', b'8', b'0', b',',
                b'0',
            ],
            expected_line1: "10 PRINT\"{CLR}HI\":POKE53280,0",
        },
        DialectCase {
            name: "Plus/4 BASIC V3.5",
            system: System::Plus4,
            expected_dialect: BasicDialect::V35,
            origin: 0x1001,
            // 10 GRAPHIC1,1:COLOR0,1:SOUND1,500,10
            line1_body: &[
                0xDE, b'1', b',', b'1', b':', 0xE7, b'0', b',', b'1', b':', 0xDA, b'1', b',', b'5',
                b'0', b'0', b',', b'1', b'0',
            ],
            expected_line1: "10 GRAPHIC1,1:COLOR0,1:SOUND1,500,10",
        },
        DialectCase {
            name: "PET BASIC V4.0",
            system: System::Pet40,
            expected_dialect: BasicDialect::V4,
            origin: 0x0401,
            // 10 DIRECTORYD0:CATALOG
            line1_body: &[0xDA, b'D', b'0', b':', 0xD7],
            expected_line1: "10 DIRECTORYD0:CATALOG",
        },
        DialectCase {
            name: "C128 BASIC V7.0",
            system: System::C128,
            expected_dialect: BasicDialect::V7,
            origin: 0x1C01,
            // 10 FAST:BANK15:X=POINTER(A):SPRITE1,1:SLOW
            line1_body: &[
                0xFE, 0x25, b':', 0xFE, 0x02, b'1', b'5', b':', b'X', 0xB2, 0xCE, 0x0A, b'(', b'A',
                b')', b':', 0xFE, 0x07, b'1', b',', b'1', b':', 0xFE, 0x26,
            ],
            expected_line1: "10 FAST:BANK15:X=POINTER(A):SPRITE1,1:SLOW",
        },
    ];

    for case in cases {
        // Compute line 2 (`20 SYS <code_addr>`) cleanly in two passes so SYS points right after $0000.
        let stub_sys = b"00000";
        let mut sys_line = vec![0x9E, b' '];
        sys_line.extend_from_slice(stub_sys);
        let (_, code_addr) =
            build_prg_with_rts(case.origin, &[(10, case.line1_body), (20, &sys_line)]);
        let sys_str = format!("{:05}", code_addr.0);
        let mut final_sys_line = vec![0x9E, b' '];
        final_sys_line.extend_from_slice(sys_str.as_bytes());
        let (data, final_code_addr) =
            build_prg_with_rts(case.origin, &[(10, case.line1_body), (20, &final_sys_line)]);
        assert_eq!(final_code_addr, code_addr);

        let mut state = AppState::new();
        state
            .load_binary(Addr(case.origin), data)
            .expect("load synthetic BASIC binary");
        state.settings.system = case.system.clone();
        state.load_system_assets();

        let decoded = state
            .create_decode_basic_command(0, None)
            .expect("decode synthetic BASIC program");
        assert_eq!(
            decoded.program.dialect, case.expected_dialect,
            "{}",
            case.name
        );
        assert_eq!(decoded.program.lines.len(), 2, "{}", case.name);
        assert_eq!(
            decoded.program.lines[0].text, case.expected_line1,
            "{}",
            case.name
        );
        assert_eq!(
            decoded.program.lines[1].text,
            format!("20 SYS {sys_str}"),
            "{}",
            case.name
        );
        assert_eq!(
            decoded.disassembled_sys,
            Some(final_code_addr),
            "{}",
            case.name
        );

        state.apply_command_with_analysis(decoded.command);
        assert_eq!(
            state.block_types[0..2],
            [BlockType::Address; 2],
            "{}",
            case.name
        );
        assert_eq!(
            state.block_types[2..4],
            [BlockType::DataWord; 2],
            "{}",
            case.name
        );
        let code_off = (final_code_addr.0 - case.origin) as usize;
        assert_eq!(
            state.block_types[code_off],
            BlockType::Code,
            "{}",
            case.name
        );
        assert_eq!(
            state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.user_side_comment.as_deref()),
            Some(case.expected_line1),
            "{}",
            case.name
        );
        assert_roundtrip_all_available_assemblers(&state, case.name);
    }
}

#[test]
fn test_petcat_prg_fixtures_all_four_basic_dialects_and_roundtrip() {
    struct PetcatFixture {
        file: &'static str,
        system: System,
        expected_dialect: BasicDialect,
        expected_origin: Addr,
        expected_code_addr: Addr,
        expected_lines: &'static [&'static str],
    }

    let fixtures = [
        PetcatFixture {
            file: "c64_basic_v2.prg",
            system: System::C64,
            expected_dialect: BasicDialect::V2,
            expected_origin: Addr(0x0801),
            expected_code_addr: Addr(0x089B),
            expected_lines: &[
                "10 REM C64 BASIC V2.0 TEST FIXTURE",
                "20 PRINT \"{CLR}{YEL}2061 HELLO\"",
                "30 FOR I=1 TO 5:POKE 1024+I,PEEK(1024)+I:NEXT I",
                "40 A=SIN(1)+{PI}",
                "50 DATA 10,20,30:READ X:IF X>0 THEN PRINT CHR$(65)",
                "900 SYS 02203",
            ],
        },
        PetcatFixture {
            file: "plus4_basic_v35.prg",
            system: System::Plus4,
            expected_dialect: BasicDialect::V35,
            expected_origin: Addr(0x1001),
            expected_code_addr: Addr(0x10CD),
            expected_lines: &[
                "10 REM PLUS/4 BASIC V3.5 TEST FIXTURE",
                "20 GRAPHIC 1,1:COLOR 0,1:COLOR 4,2",
                "30 X=RGR(0)+RCLR(1)+RLUM(1)",
                "40 DO UNTIL JOY(1):CIRCLE 1,80,80,20:BOX 1,10,10,50,50:LOOP",
                "50 SOUND 1,500,10:VOL 4:A$=HEX$(255):B=DEC(\"FF\")",
                "60 TRAP 900:IF X=0 THEN SCNCLR:ELSE PRINT A$",
                "900 SYS 04301",
            ],
        },
        PetcatFixture {
            file: "pet_basic_v40.prg",
            system: System::Pet40,
            expected_dialect: BasicDialect::V4,
            expected_origin: Addr(0x0401),
            expected_code_addr: Addr(0x04E5),
            expected_lines: &[
                "10 REM PET BASIC V4.0 TEST FIXTURE",
                "20 DIRECTORY D0:CATALOG D0",
                "30 DOPEN #2,\"TEST\",D0:RECORD #2,1:DCLOSE #2",
                "40 APPEND #3,\"LOG\",D0:DCLOSE #3",
                "50 CONCAT \"A\" TO \"B\":COPY \"B\" TO \"C\":RENAME \"C\" TO \"D\"",
                "60 HEADER \"DISK\",D0,I01:COLLECT D0:BACKUP D0 TO D1",
                "70 DSAVE \"PROG\",D0:DLOAD \"PROG\",D0:SCRATCH \"D\",D0",
                "900 SYS 01253",
            ],
        },
        PetcatFixture {
            file: "c128_basic_v70.prg",
            system: System::C128,
            expected_dialect: BasicDialect::V7,
            expected_origin: Addr(0x1C01),
            expected_code_addr: Addr(0x1D44),
            expected_lines: &[
                "10 REM C128 BASIC V7.0 TEST FIXTURE",
                "20 FAST:BANK 15:GRAPHIC 1,1:COLOR 0,1",
                "30 SPRITE 1,1:MOVSPR 1,100,100:SPRCOLOR 2,3:SPRSAV 1,A$",
                "40 A=POT(1)+BUMP(1)+PEN(0)+RSPPOS(1,0)+RSPRITE(1,0)+RSPCOLOR(1)",
                "50 B=XOR(A,1)+RWINDOW(0)+POINTER(A)",
                "60 TEMPO 8:FILTER 1000,1,0,0:ENVELOPE 1,2,3,4,5:PLAY \"CDEFG\"",
                "70 WINDOW 0,0,39,24:STASH 10,4096,0,0:FETCH 10,4096,0,0:SWAP 10,4096,0,0",
                "80 DO WHILE A>0:BEGIN:A=A-1:BEND:LOOP:SLOW",
                "900 SYS 07492",
            ],
        },
    ];

    for fixture in fixtures {
        let path = fixture_path(fixture.file);
        let mut state = AppState::new();
        let loaded = state.load_file(&path).expect("load petcat BASIC PRG");
        assert_eq!(state.origin(), fixture.expected_origin, "{}", fixture.file);
        assert_eq!(
            state.settings.system, fixture.system,
            "system auto-detected for {}",
            fixture.file
        );
        assert!(!state.is_dirty(), "auto-decoded PRG must start clean");
        assert_eq!(
            loaded.cursor_address,
            Some(fixture.expected_origin),
            "initial cursor shows decoded BASIC at origin for {}",
            fixture.file
        );
        // Line 20 of `c64_basic_v2.prg` contains `{YEL}2061` inside quotes (`$9E`) — must NOT
        // be mistaken for an executable `SYS 2061`!
        assert_eq!(
            loaded.suggested_entry_point,
            Some(fixture.expected_code_addr),
            "{}",
            fixture.file
        );

        // BASIC lines are ALREADY decoded on load without manual `Edit -> Decode BASIC`!
        assert_eq!(
            state.block_types[0..2],
            [BlockType::Address; 2],
            "{}",
            fixture.file
        );
        assert_eq!(
            state.block_types[2..4],
            [BlockType::DataWord; 2],
            "{}",
            fixture.file
        );
        assert_eq!(
            state
                .annotations
                .get(Location::Offset(0))
                .and_then(|e| e.user_side_comment.as_deref()),
            Some(fixture.expected_lines[0]),
            "line 0 comment auto-populated on load for {}",
            fixture.file
        );

        // Verify full line-by-line decoding matches VICE `petcat` expectations.
        let decoded = state
            .create_decode_basic_command(0, None)
            .expect("decode petcat BASIC PRG");
        assert_eq!(
            decoded.program.dialect, fixture.expected_dialect,
            "{}",
            fixture.file
        );
        let actual_lines: Vec<&str> = decoded
            .program
            .lines
            .iter()
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(actual_lines, fixture.expected_lines, "{}", fixture.file);

        // Confirming `ImportContextDialog` disassembles the `SYS` routine and keeps BASIC intact.
        let code_off = (fixture.expected_code_addr.0 - fixture.expected_origin.0) as usize;
        assert_eq!(
            state.block_types[code_off],
            BlockType::Undefined,
            "SYS code stays Undefined until ImportContext confirms for {}",
            fixture.file
        );
        state.apply_import_context(
            fixture.system.clone(),
            fixture.expected_origin,
            fixture.expected_code_addr,
            EntryAnalysisMode::AnalyzeAndLabel,
        );
        assert_eq!(
            state.block_types[0..2],
            [BlockType::Address; 2],
            "{}",
            fixture.file
        );
        assert_eq!(
            state.block_types[code_off],
            BlockType::Code,
            "appended 6502 routine must be disassembled as Code for {}",
            fixture.file
        );
        assert_roundtrip_all_available_assemblers(&state, fixture.file);
    }

    // Switching `$1001` from Plus/4 (BASIC V3.5) to VIC-20 (BASIC V2.0) in ImportContext must
    // re-detokenize BASIC line comments in V2.0 (where `$DE` is no longer `GRAPHIC`).
    let p4_path = fixture_path("plus4_basic_v35.prg");
    let mut state = AppState::new();
    let loaded = state.load_file(&p4_path).expect("load plus4_basic_v35.prg");
    let line20_offset = state
        .annotations
        .iter()
        .find_map(|(loc, entry)| {
            entry
                .user_side_comment
                .as_deref()
                .filter(|c| c.starts_with("20 GRAPHIC"))
                .and_then(|_| loc.offset())
        })
        .expect("line 20 decoded as Plus/4 V3.5 GRAPHIC on load");
    state.apply_import_context(
        System::Vic20,
        Addr(0x1001),
        loaded.suggested_entry_point.expect("SYS entry"),
        EntryAnalysisMode::AnalyzeAndLabel,
    );
    let redetokenized = state
        .annotations
        .get(Location::Offset(line20_offset))
        .and_then(|e| e.user_side_comment.as_deref())
        .expect("line 20 comment after VIC-20 switch");
    assert!(
        redetokenized.contains("{$DE}"),
        "switching Plus/4 -> VIC-20 must re-detokenize $DE as non-V2 token: {redetokenized}"
    );
}
