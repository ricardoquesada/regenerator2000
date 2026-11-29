//! Error types returned by 6502 emulation unpacking and packer detection.

use thiserror::Error;

/// Represents errors from binary unpacking and depacking heuristics.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum UnpackError {
    /// Indicates that the input buffer is empty.
    #[error("Empty input data")]
    EmptyData,

    /// Indicates that the BASIC header contains no `SYS` entry point.
    #[error("Could not find SYS entry point")]
    NoEntryPoint,

    /// Indicates that Phase 1 reached the instruction limit before finding the depacker.
    #[error("Phase 1 timeout: depacker not found")]
    Phase1Timeout,

    /// Indicates that Phase 2 reached the instruction limit before decompression finished.
    #[error("Phase 2 timeout: decompression did not finish")]
    Phase2Timeout,

    /// Indicates that decompression wrote no bytes to memory.
    #[error("No memory was modified during decompression")]
    NothingWritten,

    /// Indicates that the detected entry point lies outside the unpacked memory range.
    #[error(
        "Invalid unpacked range (${start_addr:04X}-${end_addr:04X}): entry point ${entry_point:04X} is outside range"
    )]
    InvalidAddressRange {
        /// First address of the unpacked region.
        start_addr: u16,
        /// Last address of the unpacked region.
        end_addr: u16,
        /// Detected execution entry point address.
        entry_point: u16,
    },

    /// Indicates an unknown signature or an unsupported packer format.
    #[error("Unsupported packer format signature: {0}")]
    UnknownSignature(String),

    /// Indicates a buffer underflow while reading the compressed stream.
    #[error("Decompression buffer underflow at offset ${0:04X}")]
    BufferUnderflow(usize),

    /// Indicates a corrupt payload header in the packed binary.
    #[error("Corrupt depacker payload header")]
    CorruptHeader,

    /// Indicates that unpacked output overlaps a reserved address range.
    #[error("Destination memory collision at range ${start:04X}-${end:04X}")]
    MemoryCollision {
        /// First address of the collision range.
        start: u16,
        /// Last address of the collision range.
        end: u16,
    },
}
