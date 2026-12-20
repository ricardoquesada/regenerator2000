//! 6502 binary packer detection and unpacker lifecycle specifications.
//!
//! Defines 26 Commodore 8-bit packer families (currently targeting
//! [`TargetMachine::C64`](crate::TargetMachine::C64)) and [`PackerInfo`] detection-time
//! hints. [`REGISTRY`] lists entries in ascending [`PackerSpec::priority`] order matching `unp64`
//! (`_Scanners.c`) so [`detect`] returns the highest-priority match.

pub(crate) mod action_replay;
pub(crate) mod alz64;
pub(crate) mod antiram;
pub(crate) mod byteboozer;
pub(crate) mod card_cruncher;
pub(crate) mod ccs;
pub(crate) mod comp64k;
pub(crate) mod cruel_cruncher;
pub(crate) mod dali;
pub(crate) mod eagle;
pub(crate) mod eca;
pub(crate) mod exomizer;
pub(crate) mod fast_packer;
pub(crate) mod final_cartridge;
mod info;
pub(crate) mod mc_cracken;
pub(crate) mod pucrunch;
pub mod registry;
pub(crate) mod sixpack_gp;
pub(crate) mod spark_packer;
pub mod spec;
pub(crate) mod super_cruncher;
pub(crate) mod tbc;
pub(crate) mod time_cruncher;
pub(crate) mod tiny_crunch;
pub(crate) mod triad;
pub(crate) mod tscrunch;
pub(crate) mod turbo_cruncher;
pub(crate) mod zx02;

pub use info::PackerInfo;
pub use registry::{
    DetectedPacker, REGISTRY, detect, detect_all, detect_all_in_specs, detect_in_specs,
    detect_spec, detect_spec_in, find_entry_by_name,
};
pub use spec::{
    AddrSource, Anchor, Bounds, CpuReg, Hints, HooksFactory, LoadedImage, MemoryPatch, PackerHooks,
    PackerId, PackerSpec, Pat, PatchAddr, PointerGuard, RefineContext, Registers, ResolveFn,
    ResolvedSpec, Signature, SignatureMatch, StepContext, StepFilter, is_valid_packer_id, sig,
    system_matches,
};
