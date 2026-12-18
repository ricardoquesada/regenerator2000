//! Integration tests for user side comment precedence over system comments.

#![allow(clippy::expect_used, clippy::panic)]
use regenerator2000_core::disassembler::Disassembler;
use regenerator2000_core::state::{
    Addr, AnnotationManager, Assembler, BlockType, DocumentSettings, Location,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn test_user_comments_override_system_comments() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };

    let disassembler = Disassembler::new();
    let labels = BTreeMap::new();
    let origin = Addr(0x1000);

    let mut ann = AnnotationManager::default();
    ann.update(Location::Offset(0), |e| {
        e.system_comment = Some("System Comment".to_string());
        e.user_side_comment = Some("User Comment".to_string());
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
    assert_eq!(lines[0].comment, "User Comment");
}

#[test]
fn test_user_comments_fallthrough() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };

    let disassembler = Disassembler::new();
    let labels = BTreeMap::new();
    let origin = Addr(0x1000);

    let mut ann = AnnotationManager::default();
    // Only system comment for 0x1000; no user comment
    ann.update(Location::Offset(0), |e| {
        e.system_comment = Some("System Comment".to_string());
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
    assert_eq!(lines[0].comment, "System Comment");
}

#[test]
fn test_user_comments_referenced_address() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };

    let disassembler = Disassembler::new();
    let labels = BTreeMap::new();
    let origin = Addr(0x1000);

    // 0x2000 is external and referenced
    let mut ann = AnnotationManager::default();
    ann.update(Location::external_base(Addr(0x2000)), |e| {
        e.system_comment = Some("System Ref Comment".to_string());
        e.user_side_comment = Some("User Ref Comment".to_string());
    });

    // JMP $2000
    let code = vec![0x4C, 0x00, 0x20];
    let block_types = vec![BlockType::Code, BlockType::Code, BlockType::Code];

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
    // Should contain User Ref Comment
    assert!(lines[0].comment.contains("User Ref Comment"));
    assert!(!lines[0].comment.contains("System Ref Comment"));
}
