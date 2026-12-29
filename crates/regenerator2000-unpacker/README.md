# regenerator2000-unpacker

This crate unpacks Commodore 8-bit programs and detects 26 packer families through 6502 CPU emulation.

[Regenerator 2000](https://github.com/ricardoquesada/regenerator2000) provides this crate. `regenerator2000-unpacker` runs packed PRG programs inside a sandboxed MOS 6502 CPU. It finds the depacker stub, tracks unpacked RAM writes, and extracts the original program and entry point.

## Features

- **Two-phase 6502 sandbox:** Phase 1 executes from the entry point or parsed BASIC `SYS` stub until it reaches the depacker. Phase 2 tracks RAM writes until control transfers to unpacked code or hits a trapped exit vector.
- **26 built-in packer families and generic fallback:** The detector identifies Exomizer, Dali, `ByteBoozer`, `PUCrunch`, `TSCrunch`, `ALZ64`, `ZX02`, `TinyCrunch`, `Action Replay`, `Final Cartridge III`, and 16 more families. Custom stubs still unpack through RAM-write tracking.
- **System-agnostic `TargetMachine` profiles:** `TargetMachine` configures RAM start, BASIC start, screen RAM, and IRQ vectors without hardcoded C64 constants. It supports C64, C128, VIC-20, Plus/4, C16, PET, and Commodore disk drives.
- **Bound provenance and trace diagnostics:** `UnpackReport` records which source set the start and end bounds (`BoundSource`). It also keeps the recent execution trace.

## Cargo Features

- **`embedded-roms`** *(enabled by default)*: Embeds default C64 BASIC, KERNAL, and Character ROM images as zero-copy `Cow<'static, [u8]>` slices. These binary images are original Commodore 64 ROMs and are not covered by the crate's MIT or Apache-2.0 source license (see [License](#license)). Disable `embedded-roms` with `default-features = false` if you pass ROM slices via `UnpackConfig` or require a strictly MIT/Apache-2.0 dependency tree.

## Quick Start

Add `regenerator2000-unpacker` to `Cargo.toml`:

```toml
[dependencies]
regenerator2000-unpacker = "1.0.0-rc2"
```

Unpack a Commodore PRG program:

```rust
use regenerator2000_unpacker::{TargetMachine, UnpackConfig, unpack};

// Minimal BASIC header (`10 SYS 2061`) followed by `LDA #$60; STA $0900; JMP $FFD5`.
let prg = [
    0x0B, 0x08, 0x0A, 0x00, 0x9E, b'2', b'0', b'6', b'1', 0x00, 0x00, 0x00,
    0xA9, 0x60,       // LDA #$60 (RTS)
    0x8D, 0x00, 0x09, // STA $0900
    0x4C, 0xD5, 0xFF, // JMP $FFD5 (KERNAL LOAD exit trap)
];
let config = UnpackConfig::default().with_target_machine(TargetMachine::C64);
let result = unpack(&prg, 0x0801, &config, None).expect("unpack succeeds");
assert_eq!(result.start_addr, 0x0801);
assert_eq!(result.end_addr, 0x0900);
```

## Documentation

- [Binary Unpacker Guide](https://retro.moe/regenerator2000/unpacker/)
- [Architecture Overview](https://retro.moe/regenerator2000/architecture/)

## Acknowledgements

- [unp64](https://csdb.dk/release/?id=260619) by iAN CooG forms the algorithmic foundation and detector lineage for this crate.

## License

The Rust source code in this crate is dual-licensed under MIT and Apache 2.0.

The optional `embedded-roms` feature bundles original Commodore 64 system ROM images (`assets/roms/c64/basic-901226-01.bin`, `kernal-901227-03.bin`, and `characters-901225-01.bin`, copyright Commodore Business Machines / Microsoft for BASIC). Those ROM binaries are **not** covered by the MIT or Apache 2.0 license. Disable `embedded-roms` (`default-features = false`) to exclude them from your build.
