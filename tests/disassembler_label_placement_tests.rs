#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use regenerator2000_core::disassembler::Disassembler;
use regenerator2000_core::state::Addr;
use regenerator2000_core::state::{
    AnnotationManager, Assembler, BlockType, DocumentSettings, Label, LabelKind, LabelType,
    Location,
};
use std::collections::BTreeMap;

#[test]
fn test_tass_label_placement_on_text() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };
    let disassembler = Disassembler::new();
    let mut labels = BTreeMap::new();
    let origin = regenerator2000_core::state::Addr(0x1000);
    let mut cross_refs = BTreeMap::new();
    cross_refs.insert(
        regenerator2000_core::state::Addr(0x1000),
        vec![regenerator2000_core::state::XRef::new(
            regenerator2000_core::state::Addr(0x2000),
            regenerator2000_core::state::XRefKind::Read,
        )],
    );

    // Label at start of text block
    labels.insert(
        regenerator2000_core::state::Addr(0x1000),
        vec![Label {
            name: "TextLabel".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::AbsoluteAddress,
        }],
    );

    // "ABC"
    let code = vec![0x41, 0x42, 0x43];
    let block_types = vec![BlockType::PetsciiText; 3];

    let lines = disassembler.disassemble(
        &code,
        &block_types,
        &labels,
        origin,
        &settings,
        &{
            let mut ann = AnnotationManager::default();
            let m: &BTreeMap<regenerator2000_core::state::Addr, String> = // user_side_comments
        &BTreeMap::new();
            for (a, c) in m {
                let off = a.0.checked_sub(origin.0).map(usize::from);
                let loc = match off {
                    Some(o) if o < code.len() => Location::Offset(o),
                    _ => Location::external_base(*a),
                };
                ann.update(loc, |e| e.user_line_comment = Some(c.clone()));
            }
            let m: &BTreeMap<regenerator2000_core::state::Addr, regenerator2000_core::state::ImmediateFormat> = // user_line_comments
        &BTreeMap::new();
            for (a, f) in m {
                let off = a.0.checked_sub(origin.0).map(usize::from);
                let loc = match off {
                    Some(o) if o < code.len() => Location::Offset(o),
                    _ => Location::external_base(*a),
                };
                ann.update(loc, |e| e.immediate_format = Some(*f));
            }
            ann
        },
        // immediate_value_formats
        &cross_refs,
        // cross_refs
        &[],
        &std::collections::BTreeSet::new(),
    );

    // Expected Tass output:
    // .encode
    // .enc "none"
    // TextLabel .text "ABC"
    // .endencode

    // Find the line with the label
    let labeled_line = lines
        .iter()
        .find(|l| l.label.is_some())
        .expect("Should have a labeled line");

    // VALIDATE: Check that the labeled line is ".text", NOT ".encode"
    assert_eq!(
        labeled_line.mnemonic, ".text",
        "Label should be on .text line, found on {}",
        labeled_line.mnemonic
    );
    assert_eq!(labeled_line.label.as_deref(), Some("TextLabel"));

    // VALIDATE: Check that the line with label ALSO has the comment
    assert!(
        labeled_line.comment.contains("x-ref: $2000"),
        "Comment should be on line with label (.text), found: '{}'",
        labeled_line.comment
    );
}

#[test]
fn test_tass_label_placement_on_screencode() {
    let settings = DocumentSettings {
        assembler: Assembler::Tass64,
        ..Default::default()
    };
    let disassembler = Disassembler::new();
    let mut labels = BTreeMap::new();
    let origin = regenerator2000_core::state::Addr(0x1000);

    // Add side comment
    let mut user_side_comments = BTreeMap::new();
    user_side_comments.insert(Addr(0x1000), "My Side Comment".to_string());

    // Label at start of screencode block
    labels.insert(
        regenerator2000_core::state::Addr(0x1000),
        vec![Label {
            name: "ScreenLabel".to_string(),
            kind: LabelKind::User,
            label_type: LabelType::AbsoluteAddress,
        }],
    );

    // "ABC" (sc 1,2,3)
    let code = vec![1, 2, 3];
    let block_types = vec![BlockType::ScreencodeText; 3];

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
            ann
        },
        &BTreeMap::new(),
        &[],
        &std::collections::BTreeSet::new(),
    );

    // Expected Tass output:
    // .encode
    // .enc "screen"
    // ScreenLabel .text "ABC"
    // .endencode

    // Find the line with the label
    let labeled_line = lines
        .iter()
        .find(|l| l.label.is_some())
        .expect("Should have a labeled line");

    // VALIDATE: Check that the labeled line is ".text", NOT ".encode"
    assert_eq!(
        labeled_line.mnemonic, ".text",
        "Label should be on .text line, found on {}",
        labeled_line.mnemonic
    );
    assert_eq!(labeled_line.label.as_deref(), Some("ScreenLabel"));

    // VALIDATE: Check that the line with label ALSO has the comment
    assert!(
        labeled_line.comment.contains("My Side Comment"),
        "Comment should be on line with label (.text), found: '{}'",
        labeled_line.comment
    );
}
