//! Pure unit tests for the shared corpus module.
//!
//! Two targets compile the corpus module (the compare binary and the corpus
//! integration test), so these tests run twice. They stay pure with no file
//! system and no environment variables. The in-memory [`MemFixtures`] resolver
//! supplies fixtures, and one deterministic xorshift memory buffer supplies
//! payloads.
//!
//! This file provides the shared builders. Each submodule tests one library
//! module.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod baseline;
mod classify;
mod filter;
mod manifest;
mod oracle;
mod report;
mod runner;
mod validate;
mod values;

use super::*;
use regenerator2000_unpacker::TargetMachine;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Size of the 6502 address space in bytes.
const ADDRESS_SPACE: usize = 0x1_0000;

/// The `unp64` version in every synthetic record.
const UNP64_VERSION: &str = "2.42";

// ─────────────────────────────── bytes ───────────────────────────────

/// Generates deterministic pseudo-random bytes with xorshift32
/// (`tests/parser_fuzz_test.rs`). Seeds must be non-zero.
fn pseudo_random_bytes(seed: u32, len: usize) -> Vec<u8> {
    let mut state = seed;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        out.push(state as u8);
    }
    out
}

/// One shared 64 KB memory buffer. Every image and `unp64` observation reads
/// from this buffer, so two windows over the same addresses agree.
static MEMORY: LazyLock<Vec<u8>> =
    LazyLock::new(|| pseudo_random_bytes(0x00C0_FFEE, ADDRESS_SPACE));

/// Returns the shared memory bytes over `start..=end`.
fn mem_bytes(start: u16, end: u16) -> Vec<u8> {
    MEMORY[usize::from(start)..=usize::from(end)].to_vec()
}

/// Returns the range `start..=end` and panics on an inverted range.
fn range(start: u16, end: u16) -> AddrRange {
    AddrRange::new(start, end).expect("test AddrRange must satisfy start <= end")
}

/// Builds a PRG with a little-endian load address and the payload.
fn prg(load_addr: u16, payload: &[u8]) -> Vec<u8> {
    let mut bytes = load_addr.to_le_bytes().to_vec();
    bytes.extend_from_slice(payload);
    bytes
}

// ─────────────────────────────── fixtures ───────────────────────────────

/// An in-memory fixture directory.
#[derive(Default)]
struct MemFixtures(BTreeMap<String, Vec<u8>>);

impl MemFixtures {
    /// Builds fixtures with placeholder bytes for each name.
    fn named(files: &[&str]) -> Self {
        Self(
            files
                .iter()
                .map(|file| ((*file).to_string(), vec![0x01, 0x08, 0x00]))
                .collect(),
        )
    }

    /// Adds or replaces one fixture.
    fn with(mut self, file: &str, bytes: Vec<u8>) -> Self {
        self.0.insert(file.to_string(), bytes);
        self
    }
}

impl FixtureResolver for MemFixtures {
    fn exists(&self, file: &str) -> bool {
        self.0.contains_key(file)
    }

    fn read(&self, file: &str) -> Result<Vec<u8>, CorpusError> {
        self.0
            .get(file)
            .cloned()
            .ok_or_else(|| CorpusError::MissingFixture {
                file: file.to_string(),
            })
    }
}

// ─────────────────────────────── R2000 results ───────────────────────────────

/// Builds an R2000 image over `start..=end` with bytes from the shared memory.
fn image(start: u16, end: u16, entry: u16) -> UnpackedImage {
    use regenerator2000_unpacker::{BoundSource, ExitReason, UnpackReport};
    UnpackedImage {
        start,
        end,
        entry,
        dep: 0x0100,
        packer: Some("Test Packer".to_string()),
        instructions: 12_345,
        data: mem_bytes(start, end),
        report: UnpackReport {
            exit_reason: ExitReason::WrittenCodeReached { pc: entry },
            find_depacker_instructions: 345,
            decompress_instructions: 12_000,
            start_source: BoundSource::WriteDiff,
            end_source: BoundSource::WriteDiff,
            entry_source: BoundSource::ExitPc,
            trace_tail: Vec::new(),
        },
    }
}

/// Builds a successful C64 result at load address `$0801`.
fn ok_result(file: &str, image: UnpackedImage) -> CaseResult {
    CaseResult {
        file: file.to_string(),
        load_addr: 0x0801,
        system: TargetMachine::C64,
        outcome: Ok(image),
    }
}

/// Builds a failed result with the given `UnpackError` variant name.
fn err_result(file: &str, variant: &str) -> CaseResult {
    CaseResult {
        file: file.to_string(),
        load_addr: 0x0801,
        system: TargetMachine::C64,
        outcome: Err(R2000Error {
            variant: variant.to_string(),
            message: format!("{variant} happened"),
        }),
    }
}

// ─────────────────────────────── manifest model ───────────────────────────────

/// Builds an `unp64` record over `start..=end` with bytes from the shared memory.
///
/// When the range differs from `r2000`, the overlap window is the
/// intersection hash over the shared memory.
fn record(start: u16, end: u16, entry: Unp64Entry, r2000: &UnpackedImage) -> Unp64Saved {
    let unp64_range = range(start, end);
    let r2000_range = range(r2000.start, r2000.end);
    let overlap = (unp64_range != r2000_range)
        .then(|| unp64_range.intersect(r2000_range))
        .flatten()
        .map(|window| Overlap {
            start: HexAddr(window.start()),
            end: HexAddr(window.end()),
            fnv64: Fnv64::of(&mem_bytes(window.start(), window.end())),
        });
    Unp64Saved {
        start: HexAddr(start),
        end: HexAddr(end),
        entry,
        len: u32::try_from(unp64_range.len()).expect("64KiB range length fits in u32"),
        payload_fnv64: Fnv64::of(&mem_bytes(start, end)),
        overlap,
        version: UNP64_VERSION.to_string(),
    }
}

/// Builds an `unp64` record that matches `image`.
fn matching_record(image: &UnpackedImage) -> Unp64Saved {
    record(
        image.start,
        image.end,
        Unp64Entry::Address(image.entry),
        image,
    )
}

/// Builds a failed `unp64` record.
fn failed_record(reason: &str) -> Unp64Record {
    Unp64Record::Failed(Unp64Failed {
        reason: reason.to_string(),
        version: UNP64_VERSION.to_string(),
    })
}

/// Builds a case outside any group with a saved `unp64` record.
fn case(file: &str, saved: Unp64Saved, divergence: Option<AcceptedDivergence>) -> Case {
    Case {
        file: file.to_string(),
        group: None,
        max_instructions: None,
        expected_fail: None,
        unp64: Some(Unp64Record::Saved(saved)),
        accepted_divergence: divergence,
    }
}

/// Builds an exception with the given review signature.
fn divergence(
    kind: DivergenceKind,
    fields: &[Field],
    reviewed_by: Option<&str>,
) -> AcceptedDivergence {
    AcceptedDivergence {
        kind,
        fields: FieldSet::new(fields.iter().copied()).expect("test FieldSet must be non-empty"),
        reviewed_by: reviewed_by.map(str::to_string),
        note: None,
    }
}

/// Builds an exception with a reviewer signature.
fn signed(kind: DivergenceKind, fields: &[Field]) -> AcceptedDivergence {
    divergence(kind, fields, Some("ricardoq"))
}

/// Builds a corpus without groups.
fn corpus(cases: Vec<Case>) -> Corpus {
    Corpus {
        groups: Vec::new(),
        cases,
    }
}

/// Builds a valid saved record over `$0801-$0810`.
fn simple_record() -> Unp64Saved {
    matching_record(&image(0x0801, 0x0810, 0x080D))
}

/// Builds a plain case with [`simple_record`].
fn simple_case(file: &str) -> Case {
    case(file, simple_record(), None)
}

/// Builds the `mule` group with original `mule_orig.prg`.
fn mule_group() -> Group {
    Group {
        id: "mule".to_string(),
        original: "mule_orig.prg".to_string(),
        entry: HexAddr(0x1100),
    }
}

// ─────────────────────────────── evaluation ───────────────────────────────

/// Extracts the failure reasons from a failure list.
fn reasons(failures: Vec<CaseFailure>) -> Vec<FailureReason> {
    failures.into_iter().map(|failure| failure.reason).collect()
}

/// Evaluates one result against a corpus without groups.
fn eval(corpus: &Corpus, result: &CaseResult) -> Result<CaseReport, Vec<FailureReason>> {
    let evaluator =
        Evaluator::new(corpus, &MemFixtures::default()).expect("test Evaluator should construct");
    evaluator.evaluate(result).map_err(reasons)
}

/// Joins all failure messages, one per line.
fn failure_texts(failures: &[FailureReason]) -> String {
    failures
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

// ─────────────────────────────── manifest text ───────────────────────────────

/// Builds a minimal valid manifest with `unp64_extra` inside `[case.unp64]`.
fn manifest_with_unp64(unp64_extra: &str) -> String {
    format!(
        "[[case]]\n\
         file = \"a.prg\"\n\
         [case.unp64]\n\
         start = \"$0801\"\n\
         end = \"$0810\"\n\
         entry = \"$080D\"\n\
         len = 16\n\
         payload_fnv64 = \"cbf29ce484222325\"\n\
         version = \"2.42\"\n\
         {unp64_extra}\n"
    )
}

/// Builds a manifest whose only case has a `[case.accepted_divergence]` table.
fn manifest_with_divergence(divergence_body: &str) -> String {
    format!(
        "{}[case.accepted_divergence]\n{divergence_body}\n",
        manifest_with_unp64("")
    )
}

/// Returns the parse error message of `toml_text` and panics if it parses.
fn parse_error(toml_text: &str) -> String {
    match Corpus::parse(toml_text) {
        Err(CorpusError::Parse { message }) => message,
        other => panic!("expected a parse error, got {other:?}\n--- input ---\n{toml_text}"),
    }
}
