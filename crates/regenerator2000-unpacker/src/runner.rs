//! Entry points and configuration for the 6502 emulation unpacker.

use crate::basic;
use crate::engine::{UnpackEngine, UnpackReport};
use crate::error::UnpackError;
use crate::packers::PackerId;
use crate::system::TargetMachine;
use std::borrow::Cow;

/// Configuration for the unpacker.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpackConfig {
    /// Force a specific entry point (skip BASIC `SYS` parsing and packer `forced_entry` hints).
    pub forced_entry: Option<u16>,
    /// Force the depacker address recorded when transitioning into [`crate::machine::Phase::Decompress`].
    pub forced_dep_addr: Option<u16>,
    /// Force the return address boundary (defaults to `load_addr.min(machine.ram_start())`,
    /// e.g. `$0800` on C64).
    pub forced_ret_addr: Option<u16>,
    /// Maximum instructions across both phases before timeout (default: 50 million).
    pub max_instructions: u64,
    /// Optional 8 KB BASIC ROM image (`$A000`–`$BFFF` on C64).
    ///
    /// When `None`, the engine falls back to [`crate::roms::default_basic_rom`] as a
    /// zero-copy `Cow::Borrowed` slice if the `embedded-roms` feature is enabled.
    pub basic_rom: Option<Cow<'static, [u8]>>,
    /// Optional 8 KB KERNAL ROM image (`$E000`–`$FFFF` on C64).
    ///
    /// When `None`, the engine falls back to [`crate::roms::default_kernal_rom`] as a
    /// zero-copy `Cow::Borrowed` slice if the `embedded-roms` feature is enabled.
    pub kernal_rom: Option<Cow<'static, [u8]>>,
    /// Optional 4 KB Character ROM image (`$D000`–`$DFFF` on C64).
    ///
    /// When `None`, the engine falls back to [`crate::roms::default_char_rom`] as a
    /// zero-copy `Cow::Borrowed` slice if the `embedded-roms` feature is enabled.
    pub char_rom: Option<Cow<'static, [u8]>>,
    /// Target machine architecture (default: `None`, which defaults to [`TargetMachine::C64`]
    /// during execution).
    /// Controls memory boundary ceilings, default RAM and BASIC start addresses,
    /// hardware vector locations, and target-specific memory mapping during decompression emulation.
    pub target_machine: Option<TargetMachine>,
    /// Record the last [`crate::engine::TRACE_TAIL_CAPACITY`] program counters before exit in
    /// [`UnpackReport::trace_tail`] (default: `false`).
    pub trace: bool,
}

impl UnpackConfig {
    /// Creates a default [`UnpackConfig`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forces a specific 16-bit entry point, bypassing BASIC `SYS` parsing and packer hints.
    #[must_use]
    pub const fn with_forced_entry(mut self, addr: u16) -> Self {
        self.forced_entry = Some(addr);
        self
    }

    /// Forces the depacker address recorded when entering [`crate::machine::Phase::Decompress`].
    #[must_use]
    pub const fn with_forced_dep_addr(mut self, addr: u16) -> Self {
        self.forced_dep_addr = Some(addr);
        self
    }

    /// Forces the return address boundary.
    #[must_use]
    pub const fn with_forced_ret_addr(mut self, addr: u16) -> Self {
        self.forced_ret_addr = Some(addr);
        self
    }

    /// Sets the maximum instruction budget across both emulation phases.
    #[must_use]
    pub const fn with_max_instructions(mut self, max_instructions: u64) -> Self {
        self.max_instructions = max_instructions;
        self
    }

    /// Supplies a custom 8 KB BASIC ROM image (`$A000`–`$BFFF` on C64).
    #[must_use]
    pub fn with_basic_rom(mut self, rom: impl Into<Cow<'static, [u8]>>) -> Self {
        self.basic_rom = Some(rom.into());
        self
    }

    /// Supplies a custom 8 KB KERNAL ROM image (`$E000`–`$FFFF` on C64).
    #[must_use]
    pub fn with_kernal_rom(mut self, rom: impl Into<Cow<'static, [u8]>>) -> Self {
        self.kernal_rom = Some(rom.into());
        self
    }

    /// Supplies a custom 4 KB Character ROM image (`$D000`–`$DFFF` on C64).
    #[must_use]
    pub fn with_char_rom(mut self, rom: impl Into<Cow<'static, [u8]>>) -> Self {
        self.char_rom = Some(rom.into());
        self
    }

    /// Selects the [`TargetMachine`] hardware profile for emulation.
    #[must_use]
    pub const fn with_target_machine(mut self, machine: TargetMachine) -> Self {
        self.target_machine = Some(machine);
        self
    }

    /// Enables or disables recording the recent PC ring buffer in [`UnpackReport::trace_tail`].
    #[must_use]
    pub const fn with_trace(mut self, trace: bool) -> Self {
        self.trace = trace;
        self
    }
}

impl Default for UnpackConfig {
    fn default() -> Self {
        Self {
            forced_entry: None,
            forced_dep_addr: None,
            forced_ret_addr: None,
            max_instructions: 50_000_000,
            basic_rom: None,
            kernal_rom: None,
            char_rom: None,
            target_machine: None,
            trace: false,
        }
    }
}

/// Result of a successful unpack operation.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpackResult {
    /// The unpacked binary data (`mem[start_addr..=end_addr]`).
    pub data: Vec<u8>,
    /// Start address of the unpacked region.
    pub start_addr: u16,
    /// End address (inclusive) of the unpacked region.
    pub end_addr: u16,
    /// Entry point of the unpacked program.
    pub entry_point: u16,
    /// Address where the depacker code was found.
    pub dep_addr: u16,
    /// Total instructions executed across both phases.
    pub instructions_executed: u64,
    /// Stable identifier of the detected [`crate::packers::PackerSpec`], if any.
    pub packer: Option<PackerId>,
    /// Display name of the detected packer, if any.
    pub packer_name: Option<String>,
    /// Structured provenance report for how the unpacker reached its bounds and exit.
    pub report: UnpackReport,
}

impl UnpackResult {
    /// Creates an [`UnpackResult`] from the unpacked payload, address range, entry point, and report.
    #[must_use]
    pub fn new(
        data: Vec<u8>,
        start_addr: u16,
        end_addr: u16,
        entry_point: u16,
        report: UnpackReport,
    ) -> Self {
        Self {
            data,
            start_addr,
            end_addr,
            entry_point,
            dep_addr: 0,
            instructions_executed: 0,
            packer: None,
            packer_name: None,
            report,
        }
    }
}

/// Unpacks a compressed Commodore 8-bit binary using 6502 emulation.
///
/// # Arguments
///
/// * `raw_data` — the raw binary data (without the 2-byte PRG load address header)
/// * `load_addr` — the address where the binary loads in memory
/// * `config` — unpacker configuration
/// * `progress_callback` — optional callback invoked periodically with the instruction count
///
/// # Errors
///
/// Returns [`UnpackError`] when `raw_data` is empty, no `SYS` or forced entry point is
/// found, emulation writes no memory, execution exceeds [`UnpackConfig::max_instructions`],
/// or the detected entry point lies outside the unpacked range.
pub fn unpack(
    raw_data: &[u8],
    load_addr: u16,
    config: &UnpackConfig,
    progress_callback: Option<&dyn Fn(u64)>,
) -> Result<UnpackResult, UnpackError> {
    UnpackEngine::new(config, progress_callback).run(raw_data, load_addr)
}

/// Scans a flat 64 KB address-indexed memory slice for a BASIC `SYS` token at
/// `basic_start` and extracts the target jump address.
///
/// Unlike [`basic::find_sys_address`], this helper assumes `mem` is indexed directly by
/// 16-bit machine address (`load_origin = None`). When `machine` is `Some(sys)` and
/// `!sys.is_commodore_basic()`, this returns `None`.
#[must_use]
pub(crate) fn find_sys_address(
    mem: &[u8],
    basic_start: u16,
    machine: Option<TargetMachine>,
) -> Option<u16> {
    basic::find_sys_address(mem, usize::from(basic_start), None, machine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::UnpackerMemory;
    use crate::engine::UnpackEngine;
    use crate::system::default_machine;
    use crate::{BoundSource, ExitReason};
    use std::fmt::Debug;
    use std::fs;
    use std::path::Path;

    #[test]
    fn unpack_config_builders_set_fields() {
        let cfg = UnpackConfig::new()
            .with_forced_entry(0x0810)
            .with_forced_dep_addr(0x033C)
            .with_forced_ret_addr(0x0800)
            .with_max_instructions(123_456)
            .with_basic_rom(vec![1u8; 4])
            .with_kernal_rom(&[2u8; 4][..])
            .with_char_rom(vec![3u8; 4])
            .with_target_machine(TargetMachine::C128)
            .with_trace(true);
        assert_eq!(cfg.forced_entry, Some(0x0810));
        assert_eq!(cfg.forced_dep_addr, Some(0x033C));
        assert_eq!(cfg.forced_ret_addr, Some(0x0800));
        assert_eq!(cfg.max_instructions, 123_456);
        assert_eq!(cfg.basic_rom.as_deref(), Some(&[1u8; 4][..]));
        assert_eq!(cfg.kernal_rom.as_deref(), Some(&[2u8; 4][..]));
        assert_eq!(cfg.char_rom.as_deref(), Some(&[3u8; 4][..]));
        assert_eq!(cfg.target_machine, Some(TargetMachine::C128));
        assert!(cfg.trace);
    }

    #[test]
    fn unpack_config_implements_expected_traits() {
        fn assert_config_traits<T: Send + Sync + Clone + PartialEq + Eq + Debug>() {}
        fn assert_debug_clone<T: Debug + Clone>() {}
        fn assert_debug<T: Debug>() {}

        assert_config_traits::<UnpackConfig>();
        assert_config_traits::<UnpackError>();
        assert_debug_clone::<UnpackerMemory>();
        assert_debug::<UnpackEngine<'_>>();
    }

    #[test]
    fn find_sys_address_delegates_flat_ram_lookup() {
        let mut mem = vec![0u8; 0x1_0000];
        let sys_line = [0x0B, 0x08, 0x0A, 0x00, 0x9E, b'2', b'0', b'6', b'1', 0x00];
        mem[0x0801..0x0801 + sys_line.len()].copy_from_slice(&sys_line);
        assert_eq!(find_sys_address(&mem, 0x0801, None), Some(2061));
        assert_eq!(
            find_sys_address(&mem, 0x0801, Some(TargetMachine::C64)),
            Some(2061)
        );
        assert_eq!(
            find_sys_address(&mem, 0x0801, Some(TargetMachine::C1541)),
            None
        );
        assert_eq!(find_sys_address(&mem, 0x1000, None), None);
    }

    #[test]
    fn test_synthetic_xor_decryptor() {
        let mut raw = Vec::new();

        raw.extend_from_slice(&[
            0x14, 0x08, 0x0A, 0x00, 0x9E, b'2', b'0', b'6', b'2', 0x00, 0x00, 0x00,
        ]);

        while raw.len() < 0x0D {
            raw.push(0x00);
        }

        let depacker: Vec<u8> = vec![
            0xA2, 0x03, 0xBD, 0x14, 0x00, 0x49, 0xFF, 0x9D, 0x00, 0x09, 0xCA, 0x10, 0xF5, 0x4C,
            0x00, 0x09,
        ];
        let encrypted_data: Vec<u8> = vec![0x15, 0x15, 0x15, 0x9F];

        let total_copy_len = depacker.len() + encrypted_data.len();

        let source_addr: u16 = 0x081C;
        raw.extend_from_slice(&[
            0xA2,
            (total_copy_len - 1) as u8,
            0xBD,
            (source_addr & 0xFF) as u8,
            (source_addr >> 8) as u8,
            0x9D,
            0x03,
            0x00,
            0xCA,
            0x10,
            0xF7,
            0x4C,
            0x03,
            0x00,
        ]);

        let source_offset = (source_addr - 0x0801) as usize;
        while raw.len() < source_offset {
            raw.push(0x00);
        }

        raw.extend_from_slice(&depacker);
        raw.extend_from_slice(&encrypted_data);

        let config = UnpackConfig {
            max_instructions: 10_000,
            ..Default::default()
        };

        let result =
            unpack(&raw, 0x0801, &config, None).expect("synthetic packed program should unpack");
        assert_eq!(result.entry_point, 0x0900);
        assert_eq!(result.dep_addr, 0x0003);
        assert_eq!(result.start_addr, 0x0801);
        assert_eq!(result.end_addr, 0x0903);
    }

    #[test]
    fn test_unpack_lxt_compressed() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/c64_moving_tubes_lxt.dali.prg");
        let prg_data = fs::read(&path).expect("LXT Dali test PRG fixture should read");

        let load_addr = u16::from_le_bytes([prg_data[0], prg_data[1]]);
        let raw_data = &prg_data[2..];

        assert_eq!(load_addr, 0x0801, "Expected load address $0801");

        let config = UnpackConfig::default();
        let result =
            unpack(raw_data, load_addr, &config, None).expect("LXT Dali fixture should unpack");

        assert_eq!(result.dep_addr, 0x0003, "Depacker address should be $0003");
        assert_eq!(result.entry_point, 0x2E00, "Entry point should be $2E00");
        // The unpacked output starts at the original $0800 load address, one byte
        // below the packed $0801 load address, preserving the original's first byte.
        assert_eq!(result.start_addr, 0x0800, "Start address should be $0800");
        assert_eq!(result.end_addr, 0x31FF, "End address should be $31FF");

        assert!(
            result.instructions_executed > 100_000,
            "Expected >100K instructions, got {}",
            result.instructions_executed
        );
        assert!(
            result.instructions_executed < 1_000_000,
            "Expected <1M instructions, got {}",
            result.instructions_executed
        );

        assert_eq!(
            result.data.len(),
            usize::from(result.end_addr - result.start_addr) + 1,
            "Unpacked data should cover exactly $0800-$31FF"
        );
    }

    #[test]
    fn test_sbx_flags_behavior() {
        use mos6502::cpu::CPU;
        use mos6502::instruction::Nmos6502;
        use mos6502::registers::Status;
        let mut memory = UnpackerMemory::new(default_machine(), None, None, None);
        memory.mem[0] = 0xCB; // SBX #$F8
        memory.mem[1] = 0xF8;
        let mut cpu = CPU::new(memory, Nmos6502);

        cpu.registers.accumulator = 0xD8;
        cpu.registers.index_x = 0xD8;
        cpu.registers.status.set(Status::PS_CARRY, true);
        cpu.single_step();
        let carry1 = cpu.registers.status.contains(Status::PS_CARRY);
        assert_eq!(
            cpu.registers.index_x, 0xE0,
            "($D8 & $D8) - $F8 should wrap to $E0"
        );
        assert!(!carry1, "($D8 & $D8) < $F8 should clear carry");

        cpu.registers.program_counter = 0;
        cpu.registers.accumulator = 0xF8;
        cpu.registers.index_x = 0xF8;
        cpu.registers.status.set(Status::PS_CARRY, false);
        cpu.single_step();
        let carry2 = cpu.registers.status.contains(Status::PS_CARRY);
        assert_eq!(
            cpu.registers.index_x, 0x00,
            "($F8 & $F8) - $F8 should equal $00"
        );
        assert!(carry2, "($F8 & $F8) >= $F8 should set carry");
    }

    /// Verifies that [`UnpackResult`], [`UnpackReport`], [`BoundSource`], and [`ExitReason`]
    /// implement `Send + Clone + Debug`, and `UnpackResult::packer` carries `Option<PackerId>`.
    #[test]
    fn unpack_result_is_send_clone_debug() {
        fn assert_traits<T: Send + Clone + Debug>() {}

        assert_traits::<UnpackResult>();
        assert_traits::<UnpackReport>();
        assert_traits::<BoundSource>();
        assert_traits::<ExitReason>();

        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/6502/c64_moving_tubes_lxt.dali.prg");
        let prg_data = fs::read(&path).expect("LXT Dali test PRG fixture should read");
        let load_addr = u16::from_le_bytes([prg_data[0], prg_data[1]]);
        let result = unpack(&prg_data[2..], load_addr, &UnpackConfig::default(), None)
            .expect("Dali fixture should unpack");
        assert_eq!(result.packer, Some("dali"));
        assert_eq!(result.packer_name.as_deref(), Some("Dali"));
        assert_eq!(
            result.report.start_source,
            BoundSource::WriteDiff,
            "Dali start_addr comes from generic write diff"
        );
        assert_eq!(result.report.end_source, BoundSource::WriteDiff);
        assert_eq!(
            result.report.entry_source,
            BoundSource::PackerSpec { id: "dali" }
        );
    }
}
