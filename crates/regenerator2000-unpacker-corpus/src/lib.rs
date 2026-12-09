//! Internal differential corpus harness library for `regenerator2000-unpacker`.
//!
//! Exposes [`corpus`] so both the `unpacker_compare_all` binary and the
//! `tests/unpack_corpus.rs` integration test share one compiled copy of the
//! manifest model, fixture loader, evaluator, and runner.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod corpus;
