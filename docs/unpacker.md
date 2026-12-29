---
icon: material/package-up
description: Automatically decompress packed Commodore 8-bit PRG binaries inside a sandboxed 6502 CPU supporting built-in packer families and custom stubs.
---

# Binary Unpacker

Many Commodore 8-bit binaries wrap code and data inside a decompression stub. Static analysis sees only random bytes until that stub runs. Regenerator 2000 runs the depacker inside a sandboxed 6502 CPU and loads the unpacked program directly into the disassembler.

---

## Using the Unpacker

=== "On File Load (Automatic)"

    On open, Regenerator 2000 checks built-in packer signatures and computes Shannon entropy (default alert at `> 7.4`, adjustable via **Entropy Warning Threshold** in [Settings](settings.md)).

    When the loader detects packing, **Import Context Setup** shows a warning and selects **`< Unpack >`**. Press ++enter++ to unpack.

=== "From the Menu (Manual)"

    1. Open **File → Unpack Binary...** (press ++alt+f++ for the **File** menu).
    2. Press ++enter++ to run auto-detection, or override any option:

        | Option                     | Default                                                                                        | Purpose                                                                   |
        | :------------------------- | :--------------------------------------------------------------------------------------------- | :------------------------------------------------------------------------ |
        | **Entry Point (Hex)**      | Auto (`SYS` line)                                                                              | Machine-code start address when no BASIC `SYS` stub exists (e.g. `0810`). |
        | **Return Address (Hex)**   | `load_addr.min(ram_start)` (`$0800` C64, `$1C00` C128, `$1000` VIC-20/Plus/4/C16, `$0400` PET) | Lowest address where unpacked code should run.                            |
        | **Depacker Address (Hex)** | Auto                                                                                           | Explicit address of the depacker loop (e.g. `033C`).                      |
        | **Max Instructions**       | `50000000`                                                                                     | Safety cap before stopping emulation.                                     |

    3. Once finished, Regenerator 2000 loads the extracted memory range, runs flow analysis from the entry point, and jumps there.

=== "Via MCP (AI Agents)"

    Call `r2000_unpack_binary`. Omit any field to use auto-detection (see [MCP Integration](mcp.md#r2000_unpack_binary)):

    ```json
    {
      "name": "r2000_unpack_binary",
      "arguments": {
        "entry_point": "0810",
        "return_address": "0800",
        "depacker_address": "033C",
        "max_instructions": 100000000
      }
    }
    ```

---

## How It Works

```mermaid
flowchart LR
    Locate["`1. Locate Depacker
    Run SYS or Entry Point stub`"] --> Decompress["`2. Decompress in Sandbox
    Step 6502 CPU & track RAM writes`"] --> Load["`3. Load & Analyze
    Extract unpacked bytes & entry point`"]
```

- **Phase 1 (Locate Depacker):** Runs from the BASIC `SYS` target (or **Entry Point**) until control enters the depacker stub.
- **Phase 2 (Decompress):** Steps the stub and tracks every RAM write. It stops once execution jumps into the newly written code.
- **Hardware & ROM Traps:** Emulates C64 `$00`/`$01` PLA bank switching (exposing RAM under `$A000`, `$D000`, and `$E000`). It also traps KERNAL calls so key-wait loops never hang.
- **System-Aware Memory Map:** Sets RAM and BASIC start per platform via `TargetMachine` (`$0800`/`$0801` C64, `$1C00`/`$1C01` C128, `$1000`/`$1001` VIC-20, Plus/4, C16, `$0400`/`$0401` PET, `$0000` 1541/1571/1581 disk drives, and `Custom`).

---

## Supported Packers

Regenerator 2000 includes signature detectors and hooks for **26 built-in packer families**:

/// details | Built-in Packer Families
type: info

| Family (A–D)                | Family (E–S)           | Family (T–Z)         |
| :-------------------------- | :--------------------- | :------------------- |
| `1001 CardCruncher`         | `ECA Compactor`        | `TBC Multicompactor` |
| `6Pack/G*P`                 | `Exomizer`             | `Time Cruncher`      |
| `Action Replay`             | `Fast Packer`          | `TinyCrunch`         |
| `ALZ64`                     | `Final Cartridge III`  | `Triad Cruncher`     |
| `Antiram Packer`            | `McCracken Compressor` | `TSCrunch`           |
| `ByteBoozer`                | `PUCrunch`             | `Turbo Cruncher`     |
| `Commodore Cruncher System` | `Spark Packer`         | `ZX02`               |
| `Compress64k/Hermit`        | `Super Cruncher`       |                      |
| `Cruel Cruncher`            |                        |                      |
| `Dali`                      |                        |                      |
| `Eagle Cruncher`            |                        |                      |

///

!!! tip "Unlisted Packers Work Too"

    Custom or unknown packers still unpack via generic RAM-write tracking. The sandbox records where the stub writes bytes and captures the binary when execution jumps into them.

---

## Using as a Standalone Rust Crate

We publish the unpacker as `regenerator2000-unpacker`. External Rust tools can reuse the 6502 sandbox and packer detectors without `regenerator2000-core`. Public configuration, result, report, and specification types (`TargetMachine`, `UnpackConfig`, `UnpackResult`, `UnpackReport`, `BoundSource`, `ExitReason`, `UnpackError`) are `#[non_exhaustive]`. `UnpackResult` includes detected `packer` info and execution `report` diagnostics.

!!! note "Embedded C64 ROM Licensing"

    The default `embedded-roms` feature bundles original Commodore 64 system ROM images (`basic-901226-01.bin`, `kernal-901227-03.bin`, and `characters-901225-01.bin`, copyright Commodore Business Machines / Microsoft for BASIC). Those binary images are **not** covered by the project's MIT or Apache-2.0 source license. Disable `embedded-roms` with `default-features = false` and supply your own ROM slices via `UnpackConfig` if you require a strictly MIT/Apache-2.0 build.

```toml title="Cargo.toml"
[dependencies]
regenerator2000-unpacker = "1.0.0-rc2"

# Or disable the default `embedded-roms` feature and pass your own ROM slices via UnpackConfig:
# regenerator2000-unpacker = { version = "1.0.0-rc2", default-features = false }
```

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

---

## Troubleshooting

- **Timeout after 50M instructions:** Raise **Max Instructions** (e.g. `100000000`) for huge binaries or slow depackers.
- **No BASIC `SYS` stub:** Supply the machine-code entry address in **Entry Point (Hex)** (e.g. `0810`).
- **Custom loader exits early:** Provide **Depacker Address (Hex)** for the decompression loop or **Return Address (Hex)** for the unpacked start.
