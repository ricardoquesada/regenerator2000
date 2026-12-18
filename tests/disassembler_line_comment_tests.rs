//! Integration tests for full-line user comment rendering in the disassembler.

#![allow(clippy::expect_used, clippy::panic)]
use regenerator2000_core::disassembler::Disassembler;
use regenerator2000_core::state::{
    Addr, AnnotationManager, Assembler, BlockType, DocumentSettings, Location,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn test_user_line_comments_basic() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };

    let disassembler = Disassembler::new();
    let labels = BTreeMap::new();
    let origin = Addr(0x1000);

    // Line comment at $1000
    let mut ann = AnnotationManager::default();
    ann.update(Location::Offset(0), |e| {
        e.user_line_comment = Some("Start of routine".to_string());
    });

    let code = vec![0xEA]; // NOP
    let block_types = vec![BlockType::Code];

    let lines = disassembler.disassemble(
        &code,
        &block_types,
        &labels,
        origin,
        &settings,
        &ann,
        &BTreeMap::new(),
        &[],
        &BTreeSet::new(),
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
    let origin = Addr(0x1000);

    let mut ann = AnnotationManager::default();
    ann.update(Location::Offset(0), |e| {
        e.user_line_comment = Some("Header".to_string());
        e.user_side_comment = Some("Inline note".to_string());
    });

    let code = vec![0xEA];
    let block_types = vec![BlockType::Code];

    let lines = disassembler.disassemble(
        &code,
        &block_types,
        &labels,
        origin,
        &settings,
        &ann,
        &BTreeMap::new(),
        &[],
        &BTreeSet::new(),
    );

    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].line_comment, Some("Header".to_string()));
    assert_eq!(lines[0].comment, "Inline note");
}
