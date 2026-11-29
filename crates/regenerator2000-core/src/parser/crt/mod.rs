//! Commodore `.crt` cartridge image parser, hardware registry, and memory view builder.
//!
//! Splits `.crt` handling into container/packet parsing (`format`), the 88-entry VICE
//! C64 hardware specification table (`registry`), and hardware-faithful 6502 view synthesis
//! (`loader`).

mod format;
mod loader;
mod registry;

pub use format::{CrtChip, CrtHeader, CrtMachine, parse_crt_chips};
pub use loader::{CartridgeView, build_cartridge_views};
pub use registry::{
    BootLayout, C64_HARDWARE_SPECS, C64CartBootMode, CrtHardwareSpec, hardware_name, hardware_spec,
};
