---
icon: material/code-braces
description: Export and roundtrip-verify byte-identical 6502 assembly for 64tass, ACME, KickAssembler, and ca65.
---

# Supported Assemblers

Regenerator 2000 exports assembly source for four 6502 assemblers. It can also reassemble the output and check byte-for-byte parity against your original binary.

| Assembler                     | Build Command                                        | Notes                                                                               |
| :---------------------------- | :--------------------------------------------------- | :---------------------------------------------------------------------------------- |
| **[64tass][tass_url]**        | `64tass -C -o output.prg input.asm`                  | Case-sensitive (`-C`), scopes (`.block`), `.encode`, and `-i` for illegal opcodes   |
| **[ACME][acme_url]**          | `acme -f cbm -o output.prg input.asm`                | `-f cbm` prepends the 2-byte PRG load address (`--cpu 6510` for illegal opcodes)    |
| **[KickAssembler][kick_url]** | `java -jar KickAss.jar input.asm`                    | Requires JRE. Set `KICKASS_JAR` for `--verify`                                      |
| **[ca65 (cc65)][ca65_url]**   | `cl65 -t c64 -C c64-asm.cfg -o output.prg input.asm` | Custom linker `.cfg` needed if origin ≠ `$0801` (`--cpu 6502X` for illegal opcodes) |

[tass_url]: https://tass64.sourceforge.net/
[acme_url]: https://sourceforge.net/projects/acme-crossass/
[kick_url]: https://theweb.dk/KickAssembler
[ca65_url]: https://cc65.github.io/

---

## Per-Assembler Setup

=== "64tass"

    **64tass** is a multi-pass optimizing macro assembler for the 65xx family ([homepage][tass_url]).

    ```bash
    64tass -C -o output.prg input.asm
    ```

    - `-C`: Preserves case sensitivity for exported labels and enums.
    - `-o`: Output `.prg` file path.

=== "ACME"

    **ACME** is a fast cross-assembler targeting 6502, 6510, and 65816 ([homepage][acme_url]).

    ```bash
    acme -f cbm -o output.prg input.asm
    ```

    - `-f cbm`: Emits CBM `.prg` format (including the 2-byte load header).
    - `-o`: Output `.prg` file path.

=== "KickAssembler"

    **KickAssembler** is a Java-based 6502 assembler with built-in scripting ([homepage][kick_url]).

    ```bash
    java -jar KickAss.jar input.asm
    ```

    KickAssembler outputs a `.prg` file automatically.

    !!! tip "Setting `KICKASS_JAR` for `--verify`"

        Because KickAssembler runs from a `.jar`, set `KICKASS_JAR` (otherwise Regenerator 2000 looks in the current working directory):

        === "macOS / Linux"

            ```bash
            export KICKASS_JAR="$HOME/bin/KickAss.jar"
            ```

        === "Windows"

            ```powershell
            setx KICKASS_JAR "C:\Tools\KickAssembler\KickAss.jar"
            ```

=== "ca65"

    **ca65** ships with the **cc65** suite ([homepage][ca65_url]). Assemble and link Regenerator 2000's single-file output with `cl65`:

    ```bash
    cl65 -t c64 -C c64-asm.cfg -o output.prg input.asm
    ```

    If your program's origin is `$0801`, cc65's stock [c64-asm.cfg][c64-asm.cfg] works directly. For any other origin, copy it and adjust `STARTADDRESS` (see the [ld65 docs][cc65-docs]).

    /// details | Default `c64-asm.cfg` Linker Config
        type: example

    ```sh title="c64-asm.cfg"
    FEATURES {
        STARTADDRESS: default = $0801; # (1)!
    }
    SYMBOLS {
        __LOADADDR__: type = import;
    }
    MEMORY {
        ZP:       file = "", start = $0002,  size = $00FE,      define = yes;
        LOADADDR: file = %O, start = %S - 2, size = $0002; # (2)!
        MAIN:     file = %O, start = %S,     size = $D000 - %S;
    }
    SEGMENTS {
        ZEROPAGE: load = ZP,       type = zp,  optional = yes;
        LOADADDR: load = LOADADDR, type = ro;
        EXEHDR:   load = MAIN,     type = ro,  optional = yes;
        CODE:     load = MAIN,     type = rw;
        RODATA:   load = MAIN,     type = ro,  optional = yes;
        DATA:     load = MAIN,     type = rw,  optional = yes;
        BSS:      load = MAIN,     type = bss, optional = yes, define = yes;
    }
    ```

    1. Change `$0801` (or pass `--start-addr`) if your binary loads elsewhere.
    2. Reserves the 2-byte `.prg` load-address header immediately before `MAIN`.
    ///

[c64-asm.cfg]: https://github.com/cc65/cc65/blob/master/cfg/c64-asm.cfg
[cc65-docs]: https://cc65.github.io/doc/ld65.html#s5

---

## Assembler Syntax Comparison

### Fill Directives

Contiguous runs of identical bytes meeting the **Fill run threshold** in [Document Settings](settings.md) emit fill directives:

| Assembler         | Directive | Example (`10` zero bytes) |
| :---------------- | :-------- | :------------------------ |
| **64tass**        | `.fill`   | `.fill 10, $00`           |
| **ACME**          | `!fill`   | `!fill 10, $00`           |
| **ca65**          | `.res`    | `.res 10, $00`            |
| **KickAssembler** | `.fill`   | `.fill 10, $00`           |

### Scope Directives

Scopes isolate local label names inside subroutines (see [Block Types — Scopes](blocks.md#scopes)):

| Assembler         | Start Directive | End Directive | Notes                                                                  |
| :---------------- | :-------------- | :------------ | :--------------------------------------------------------------------- |
| **64tass**        | `.block`        | `.bend`       | Scope label precedes `.block`                                          |
| **ACME**          | —               | —             | Not supported (omitted on export)                                      |
| **ca65**          | `.proc`         | `.endproc`    | Unnamed scopes use `unnamed_scope_<addr>` (`_r<id>_<addr>` in regions) |
| **KickAssembler** | `{`             | `}`           | Scope label precedes `{`                                               |

### Local Labels & Width Prefixes

- **Local label prefixes:** `64tass` uses `_`, `ACME` uses `.`, `ca65` uses `@`, and `KickAssembler` uses `{}` scopes.
- **Width prefixes (Preserve Long Bytes):** Forced absolute emits `@w ` (`64tass`), `+2` (`ACME`), `a:` (`ca65`), or `.abs` (`KickAssembler`). Forced ZP emits `z:` (`ca65`), `+1` (`ACME`), or `.zp` (`KickAssembler`).

### Relocated / Pseudo-PC Directives

Address Regions emit native pseudo-PC directives with optional physical pre-labels (see [Block Types — Address Regions & Relocated Code](blocks.md#address-regions-relocated-code)):

| Assembler         | Start Directive     | End Directive     | Notes                                                                                             |
| :---------------- | :------------------ | :---------------- | :------------------------------------------------------------------------------------------------ |
| **64tass**        | `.logical $XXXX`    | `.endlogical`     | Places optional physical pre-label outside block                                                  |
| **ACME**          | `!pseudopc $XXXX {` | `}`               | Wraps relocated span in braces                                                                    |
| **ca65**          | `.org $XXXX`        | `.reloc` + `.org` | Emits `.reloc` (and `.org` when Base Space resumes). Omitted at EOF or before an adjacent `.org`. |
| **KickAssembler** | `.pseudopc $XXXX {` | `}`               | Optional physical pre-label precedes `.pseudopc`                                                  |

---

## Checking Exports (`--verify`)

Run `--verify` to export, reassemble, and check byte parity across all installed assemblers (supports up to 64 KB with Address Regions and gaps). Use `--assembler <NAME>` with `--export-asm` to pick one assembler:

```bash
regenerator2000 --verify my_project.regen2000proj
```

*(Enables `--headless` automatically. If an assembler is missing from `PATH` (`64tass`, `acme`, `cl65`, or `KICKASS_JAR`), Regenerator 2000 skips it as long as at least one assembler runs.)*

```text title="Sample output"
Roundtrip Export Verification
=============================
  ✓ 64tass — byte-identical (2049 bytes)
  ✓ ACME — byte-identical (2049 bytes)
  ✓ ca65 — byte-identical (2049 bytes)
  ✓ KickAssembler — byte-identical (2049 bytes)

✓ All roundtrip verifications passed.
```
