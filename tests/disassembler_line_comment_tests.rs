#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use regenerator2000_core::disassembler::Disassembler;
use regenerator2000_core::state::Addr;
use regenerator2000_core::state::{
    AnnotationManager, Assembler, BlockType, DocumentSettings, Location,
};
use std::collections::BTreeMap;

#[test]
fn test_user_line_comments_basic() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };

    let disassembler = Disassembler::new();
    let labels = BTreeMap::new();
    let origin = regenerator2000_core::state::Addr(0x1000);

    // Map for line comments
    let mut user_line_comments = BTreeMap::new();
    user_line_comments.insert(Addr(0x1000), "Start of routine".to_string());

    let code = vec![0xEA]; // NOP
    let block_types = vec![BlockType::Code];

    let lines = disassembler.disassemble(
        &code,
        &block_types,
        &labels,
        origin,
        &settings,
        &{
            let mut ann = AnnotationManager::default();
            let m: &BTreeMap<regenerator2000_core::state::Addr, String> = // system side comments
        &BTreeMap::new();
            for (a, c) in m {
                let off = a.0.checked_sub(origin.0).map(usize::from);
                let loc = match off {
                    Some(o) if o < code.len() => Location::Offset(o),
                    _ => Location::external_base(*a),
                };
                ann.update(loc, |e| e.user_side_comment = Some(c.clone()));
            }
            let m: &BTreeMap<regenerator2000_core::state::Addr, String> = // user side comments
        &user_line_comments;
            for (a, c) in m {
                let off = a.0.checked_sub(origin.0).map(usize::from);
                let loc = match off {
                    Some(o) if o < code.len() => Location::Offset(o),
                    _ => Location::external_base(*a),
                };
                ann.update(loc, |e| e.user_line_comment = Some(c.clone()));
            }
            ann
        },
        &BTreeMap::new(),
        &[],
        &std::collections::BTreeSet::new(),
    );

    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].line_comment, Some("Start of routine".to_string()));
    assert_eq!(lines[0].comment, ""); // No side comment
}

#[test]
fn test_user_line_and_side_comments_coexist() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };

    let disassembler = Disassembler::new();
    let labels = BTreeMap::new();
    let origin = regenerator2000_core::state::Addr(0x1000);

    let mut user_line_comments = BTreeMap::new();
    user_line_comments.insert(Addr(0x1000), "Header".to_string());

    let mut user_side_comments = BTreeMap::new();
    user_side_comments.insert(Addr(0x1000), "Inline note".to_string());

    let code = vec![0xEA];
    let block_types = vec![BlockType::Code];

    let lines = disassembler.disassemble(
        &code,
        &block_types,
        &labels,
        origin,
        &settings,
        &{
            let mut ann = AnnotationManager::default();
            let m: &BTreeMap<regenerator2000_core::state::Addr, String> = &user_side_comments;
            for (a, c) in m {
                let off = a.0.checked_sub(origin.0).map(usize::from);
                let loc = match off {
                    Some(o) if o < code.len() => Location::Offset(o),
                    _ => Location::external_base(*a),
                };
                ann.update(loc, |e| e.user_side_comment = Some(c.clone()));
            }
            let m: &BTreeMap<regenerator2000_core::state::Addr, String> = &user_line_comments;
            for (a, c) in m {
                let off = a.0.checked_sub(origin.0).map(usize::from);
                let loc = match off {
                    Some(o) if o < code.len() => Location::Offset(o),
                    _ => Location::external_base(*a),
                };
                ann.update(loc, |e| e.user_line_comment = Some(c.clone()));
            }
            ann
        },
        &BTreeMap::new(),
        &[],
        &std::collections::BTreeSet::new(),
    );

    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].line_comment, Some("Header".to_string()));
    assert_eq!(lines[0].comment, "Inline note");
}
