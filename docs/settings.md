---
icon: material/cog-outline
description: Configure global Program Settings (view sync, entropy warning, themes) and per-project Document Settings (BRK handling, illegal opcodes, formatting).
---

# Settings

Regenerator 2000 splits settings into global **Program Settings** (`config.toml`) and per-file **Document Settings** (`.regen2000proj`). Editing any Document Setting marks the project dirty (`*`) until saved or reverted.

Both dialogs support `j`/`k`/`h`/`l`, scroll wheel, item clicks, and outside-click close. Document Settings also scrolls on short terminals and supports `Home`/`End` and `PageUp`/`PageDown`.

---

## Program Settings

Open with **File → Settings** or press ++alt+p++ (or ++ctrl+comma++).

### View Sync

Clicking or navigating inside **Hex Dump**, **Sprites**, **Charset**, or **Bitmap** always moves the **Disassembly View** cursor to match. Enabling any sync toggle below makes navigation **two-way**, keeping that companion view aligned as you move through the disassembly:

| Setting                | Default | Pane Shortcut        | Synchronizes                    |
| :--------------------- | :-----: | :------------------- | :------------------------------ |
| **Sync Blocks View**   |   On    | `Alt+1` / ++ctrl+1++ | Blocks structural overview pane |
| **Sync Hex Dump View** |   On    | `Alt+2` / ++ctrl+2++ | Hex dump pane                   |
| **Sync Sprites View**  |   Off   | `Alt+3` / ++ctrl+3++ | 24×21 sprite viewer pane        |
| **Sync Charset View**  |   Off   | `Alt+4` / ++ctrl+4++ | 8×8 character tile pane         |
| **Sync Bitmap View**   |   Off   | `Alt+5` / ++ctrl+5++ | Full-screen bitmap pane         |

### General, Entropy & Theme

| Setting                                     | Control                                           | Behavior                                                                                                      |
| :------------------------------------------ | :------------------------------------------------ | :------------------------------------------------------------------------------------------------------------ |
| **Open the latest file on startup**         | Checkbox *(default on)*                           | Reopens your last project on launch. `config.toml` keeps up to 20 recent project paths.                       |
| **`Default is Unexplored` (for new files)** | Checkbox *(default on)*                           | Marks all newly loaded bytes as `Undefined` instead of `Code` for manual tracing.                             |
| **Check for updates**                       | Checkbox *(default on)*                           | Checks for new releases at startup and notes newer versions in the top-right corner.                          |
| **Entropy Warning Threshold**               | ++left++ / ++right++ (`0.1` steps, `0.0`–`8.0`)   | Flags likely packed or encrypted binaries on load when Shannon entropy exceeds the threshold (default `7.4`). |
| **Theme**                                   | ++left++ / ++right++ (preview) · ++enter++ (list) | Picks from built-in 24-bit color themes (default **Dracula**). See [Themes](themes.md).                       |

`config.toml` also persists `last_vice_address` after each successful VICE connection.

---

## Document Settings

Open with **Edit → Document Settings** or press ++alt+d++ (or ++ctrl+shift+d++).

### Disassembly & Assembly Rules

| Setting                                              | Effect                                                                                                                                                         |
| :--------------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Display External Labels at top**                   | Displays external equates at the top of the Disassembly View. Exported `.asm` files always include them.                                                       |
| **Preserve long bytes** *(default on)*               | Emits explicit width prefixes (`@w`, `+2`, `.abs`) so 3-byte absolute instructions targeting zero page do not shrink to 2-byte instructions on reassembly.     |
| **BRK single byte** *(default on)*                   | Treats `BRK` as 1 byte (`$00`) instead of 2 bytes. Clear if your binary embeds a signature byte after `BRK` (see [BRK Handling](#brk-handling)).               |
| **Patch BRK**                                        | Emits `.byte` for the padding byte when `BRK single byte` is off. Forced **on** and locked for **KickAssembler** and **ca65**.                                 |
| **Use Illegal Opcodes**                              | Decodes undocumented 6502 instructions (`lax`, `sax`, `dcp`, `anc`, etc.) instead of raw `.byte` lines (see [Illegal Opcodes](#illegal-undocumented-opcodes)). |
| **Auto-generate Labels & Cross-refs** *(default on)* | Runs auto-analysis on load and after structural edits to keep auto-labels and X-Refs fresh.                                                                    |
| **Description**                                      | Project note stored in `.regen2000proj` (press ++enter++ to edit, ++enter++ to save, ++escape++ to cancel).                                                    |

### Layout & Formatting

Press `Enter` on a numeric field to type a value (`Ctrl+U` clears), or use `Left`/`Right`/`h`/`l` to step.

| Setting                  | Range / Default                   | Effect                                                                                                                                     |
| :----------------------- | :-------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------- |
| **Max X-Refs**           | `0`–`40` (default `5`)            | Maximum caller addresses printed in a line's inline `; x-ref:` comment.                                                                    |
| **Arrow Columns**        | `1`–`10` (default `6`)            | Columns reserved in the left margin for nested jump and branch arrows.                                                                     |
| **Text Line Limit**      | `1`–`80` (default `40`)           | Maximum characters emitted per line in `PETSCII Text` and `Screencode Text` blocks.                                                        |
| **Words/Addrs per line** | `1`–`8` (default `5`)             | Number of 16-bit entries grouped on a single `Word` or `Address` line.                                                                     |
| **Bytes per line**       | `1`–`40` (default `8`)            | Number of 8-bit entries grouped on a single `Byte` line.                                                                                   |
| **Fill run threshold**   | `0`–`64` (`0` = off, default `8`) | Collapses runs of `N`+ identical bytes in a `Byte` block into an assembler fill directive (see [Fill Run Threshold](#fill-run-threshold)). |

### Target System & Labels

| Setting                                                                            | Control                                 | Behavior                                                                                               |
| :--------------------------------------------------------------------------------- | :-------------------------------------- | :----------------------------------------------------------------------------------------------------- |
| **Assembler**                                                                      | ++left++ / ++right++ · ++enter++ (list) | Sets disassembly and export syntax (`64tass`, `ACME`, `KickAssembler`, or `ca65`).                     |
| **Target System**                                                                  | ++left++ / ++right++ · ++enter++ (list) | Selects hardware memory map and ROM definitions (resets active **System Labels** when changed).        |
| **System Labels** _(system-dependent)_                                             | ++space++ or ++enter++                  | Toggles built-in label groups (`KERNAL` and `SYSTEM` default on).                                      |
| **Exclude well-known addresses from auto-labels** _(system-dependent, default on)_ | Checkbox                                | Skips auto-generated and system labels for excluded addresses. Keeps user labels and cross-references. |
| **Show system comments** _(system-dependent, default on)_                          | Checkbox                                | Displays built-in hardware and ROM descriptions (e.g. `Border Color` on `$D020`) as side comments.     |

!!! note "System-Dependent Options"

    **System Labels**, **Exclude well-known addresses from auto-labels**, and **Show system comments** appear only when the selected [Target System](systems.md) defines those asset sections.

    C64 Ultimax imports disable the **KERNAL** label group and `$E000–$FFF9` KERNAL comments because cartridge ROM replaces `$E000–$FFFF`. Regular `.prg` files and non-Ultimax cartridges keep **KERNAL** enabled.

---

## Examples

### BRK Handling

Compare how four consecutive `$00` bytes disassemble under each `BRK` mode:

=== "BRK single byte (Default)"

    Each `$00` decodes as a standalone 1-byte `brk`:

    ```ca65
    $c000   brk
    $c001   brk
    $c002   brk
    $c003   brk
    ```

=== "2-byte + Patch BRK"

    Consumes 2 bytes per `BRK` and emits an explicit `.byte` for the signature/padding byte:

    ```ca65
    $c000   brk
    $c001   .byte $00 ; (1)!
    $c002   brk
    $c003   .byte $00
    ```

    1. Guarantees assemblers that emit 1-byte `brk` reassemble byte-identically.

=== "2-byte (Patch BRK off)"

    Formats the padding byte as an immediate operand (`brk #$00`, only on assemblers that support 2-byte `brk` syntax):

    ```ca65
    $c000   brk #$00
    $c002   brk #$00
    ```

### Illegal (Undocumented) Opcodes

=== "Enabled (Undocumented 6502)"

    Decodes undocumented instructions (`lax`, `dcp`, `sax`, `anc`) cleanly with full symbol and X-Ref tracking:

    ```ca65 hl_lines="2 7 9 11 14"
            sei
            lax #$00
            stx $d020        ; Border Color
            stx $d021        ; Background Color 0
            lda $d012        ; x-ref: $081b, $083b; Raster Position
            cmp #$60
            lax $0900,y      ; x-ref: $0833
            lda #$04
            dcp a_0002       ; x-ref: $082b
            bne $0829
            sax $0400
            iny
            lda #$80
            anc #$ff
    ```

=== "Disabled (Standard 6502)"

    Unsupported opcodes fall back to raw `.byte` directives and can misalign subsequent instructions:

    ```ca65 hl_lines="2-4 7-9 11-12 14-15"
            sei
            .byte $ab        ; Invalid or partial instruction
            brk
            .byte $8e
            jsr $8ed0
            lda $d012        ; Raster Position
            .byte $bf        ; Invalid or partial instruction
            brk
            .byte $09
            lda #$04
            .byte $c7        ; Invalid or partial instruction
            .byte $02        ; Invalid or partial instruction
            bne $0829
            .byte $8f        ; Invalid or partial instruction
            .byte $0b        ; Invalid or partial instruction
    ```

### Fill Run Threshold

When `N` or more consecutive identical bytes appear in a single `Byte` block (default `8`), Regenerator 2000 emits a compact fill directive:

| Assembler         | Directive            | 16 Zero Bytes Output |
| :---------------- | :------------------- | :------------------- |
| **64tass**        | `.fill count, value` | `.fill 16, $00`      |
| **ACME**          | `!fill count, value` | `!fill 16, $00`      |
| **KickAssembler** | `.fill count, value` | `.fill 16, $00`      |
| **ca65**          | `.res count, value`  | `.res 16, $00`       |

```ca65 title="16 consecutive $00 bytes (64tass)"
; Threshold disabled (0) or > 16:
.byte $00, $00, $00, $00, $00, $00, $00, $00
.byte $00, $00, $00, $00, $00, $00, $00, $00

; Threshold <= 16:
.fill 16, $00 ; (1)!
```

1. Fill compression stops at block boundaries. Labels, cross-references, splitters, or comments inside the run split it.
