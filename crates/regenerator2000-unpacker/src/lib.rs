//! 6502 emulation binary unpacker and 26-family packer detector for Commodore 8-bit programs.
//!
//! Tools like Dali, Exomizer, `PUCrunch`, `TSCrunch`, and `ByteBoozer` pack Commodore 8-bit
//! programs. This crate emulates the MOS 6502 CPU in a [`TargetMachine`] sandbox to run the
//! decompression stub, records memory writes and bound provenance in [`UnpackReport`], and
//! extracts the unpacked binary.
//!
//! # Algorithm
//!
//! The algorithm follows the **unp64** utility and uses a two-phase state machine:
//!
//! - [`Phase::FindDepacker`](machine::Phase::FindDepacker) (Phase 1): Runs from the entry point
//!   until the program counter reaches the depacker stub or drops below the return boundary.
//! - [`Phase::Decompress`](machine::Phase::Decompress) (Phase 2): Runs the depacker stub and
//!   tracks RAM writes until execution reaches the unpacked program or a trapped exit vector.
//!
//! # Cargo Features
//!
//! - `embedded-roms` *(enabled by default)*: Embeds the C64 BASIC, KERNAL, and Character ROM
//!   images in [`roms`] for zero-copy `Cow::Borrowed` fallback during C64 emulation. These three
//!   binary images are original Commodore 64 ROMs and are not covered by the crate's MIT or
//!   Apache-2.0 source license (see [`roms`] and `AUTHORS`). Disable with
//!   `default-features = false` if you supply custom ROM slices via [`UnpackConfig`] or require a
//!   strictly MIT/Apache-2.0 dependency tree.
//!
//! # Examples
//!
//! ```
//! use regenerator2000_unpacker::{TargetMachine, UnpackConfig, unpack};
//!
//! // Minimal BASIC header (`10 SYS 2061`) followed by `LDA #$60; STA $0900; JMP $FFD5`.
//! let prg = [
//!     0x0B, 0x08, 0x0A, 0x00, 0x9E, b'2', b'0', b'6', b'1', 0x00, 0x00, 0x00,
//!     0xA9, 0x60,       // LDA #$60 (RTS)
//!     0x8D, 0x00, 0x09, // STA $0900
//!     0x4C, 0xD5, 0xFF, // JMP $FFD5 (KERNAL LOAD exit trap)
//! ];
//! let config = UnpackConfig::default().with_target_machine(TargetMachine::C64);
//! let result = unpack(&prg, 0x0801, &config, None).expect("unpack succeeds");
//! assert_eq!(result.start_addr, 0x0801);
//! assert_eq!(result.end_addr, 0x0900);
//! ```

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod basic;
pub(crate) mod bus;
mod cia;
pub(crate) mod detector;
pub mod engine;
pub mod error;
pub mod machine;
pub mod packers;
pub mod roms;
mod runner;
pub mod system;

pub use engine::{BoundSource, ExitReason, TRACE_TAIL_CAPACITY, UnpackEngine, UnpackReport};
pub use error::UnpackError;
pub use packers::PackerId;
pub(crate) use runner::find_sys_address;
pub use runner::{UnpackConfig, UnpackResult, unpack};
pub use system::{IrqVector, TargetMachine, default_machine};
