//! Commodore `.crt` cartridge image parser, hardware registries, and memory view builder.
//!
//! Splits `.crt` handling into container/packet parsing (`format`), VICE hardware
//! specification tables for C64, VIC-20, C128, and Plus/4 (`registry`), and hardware-faithful
//! 6502 view synthesis plus PRG-headed cartridge fallback (`loader`).

mod format;
mod loader;
mod registry;

pub use format::{CrtChip, CrtHeader, CrtMachine, parse_crt_chips};
pub use loader::{
    CartridgeLoadSource, CartridgeView, build_cartridge_views, parse_crt_or_prg_cartridge,
    select_boot_view,
};
pub use registry::{
    BootLayout, C64_HARDWARE_SPECS, C64CartBootMode, C128_HARDWARE_SPECS, C128CartLayout,
    C128HardwareSpec, CrtHardwareSpec, PLUS4_HARDWARE_SPECS, Plus4CartLayout, Plus4HardwareSpec,
    VIC20_HARDWARE_SPECS, Vic20CartLayout, Vic20HardwareSpec, c128_hardware_spec, hardware_name,
    hardware_spec, plus4_hardware_spec, vic20_hardware_spec,
};
