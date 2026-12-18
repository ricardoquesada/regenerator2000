//! Integration tests for predefined system comments in disassembly output.

#![allow(clippy::expect_used, clippy::panic)]
use regenerator2000_core::disassembler::Disassembler;
use regenerator2000_core::state::{
    Addr, AnnotationManager, Assembler, BlockType, DocumentSettings, Location,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn test_system_comments_logic() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };

    let disassembler = Disassembler::new();
    let labels = BTreeMap::new();
    let origin = Addr(0x1000);

    let mut ann = AnnotationManager::default();
    // Comment for target address ($FF81, external)
    ann.update(Location::external_base(Addr(0xFF81)), |e| {
        e.system_comment = Some("init VIC".to_string());
    });
    // Comment for current address ($1000, offset 0)
    ann.update(Location::Offset(0), |e| {
        e.system_comment = Some("Start Routine".to_string());
    });

    // 1000: JSR $FF81
    let code = vec![0x20, 0x81, 0xFF];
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
    let line = &lines[0];

    // Mnemonic: JSR
    assert_eq!(line.mnemonic, "jsr");
    // Operand: $FF81
    assert_eq!(line.operand, "$ff81");
    // Comment should combine:
    // 1. System comment for current address (0x1000) -> "Start Routine"
    // 2. Referenced address (0xFF81) -> "init VIC"
    // Joined by "; "
    // Expected: "Start Routine; init VIC" or "init VIC; Start Routine"?
    // In code:
    // comment = get_comment(pc) -> "Start Routine"
    // then append referenced -> "Start Routine; init VIC"
    assert_eq!(line.comment, "Start Routine; init VIC");
}

#[test]
fn test_system_comment_on_sta() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };

    let disassembler = Disassembler::new();
    let labels = BTreeMap::new();
    let origin = Addr(0x2000);

    let mut ann = AnnotationManager::default();
    // D020: Border Color (external address)
    ann.update(Location::external_base(Addr(0xD020)), |e| {
        e.system_comment = Some("Border Color".to_string());
    });

    // 2000: STA $D020 (8D 20 D0)
    let code = vec![0x8D, 0x20, 0xD0];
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
    let line = &lines[0];

    assert_eq!(line.mnemonic, "sta");
    assert_eq!(line.operand, "$d020");
    // STA $D020 resolves target address $D020 and includes its system comment.
    assert_eq!(line.comment, "Border Color");
}
