---
icon: material/view-grid-outline
description: Classify memory ranges into Code, Byte, Word, Address, PETSCII, Screencode, split Lo/Hi tables, External Files, Scopes, and Splitters.
---

# Block Types and Helpers

Every byte in a project belongs to a **Block Type**. It controls how the disassembler decodes, labels, and formats that range.

Press a block shortcut on the current line, or press ++shift+v++ first to select a range in **Visual Mode**.

## Quick Reference

| Key               | Block Type                                                       | Labels & X-Refs? | Best Used For                                              |
| :---------------- | :--------------------------------------------------------------- | :--------------: | :--------------------------------------------------------- |
| ++d++             | [Disassemble Address (Flow)](#disassemble-address-flow-analysis) |       Yes        | Tracing entry points and subroutines automatically         |
| ++c++             | [Code](#code)                                                    |       Yes        | Forcing 6502 instruction decoding on a fixed range         |
| ++b++             | [Data Byte](#data-byte)                                          |        —         | Sprite/charset bytes, lookup tables, single-byte variables |
| ++w++             | [Data Word](#data-word)                                          |        —         | 16-bit numeric counters and non-pointer constants          |
| ++a++             | [Address](#address)                                              |       Yes        | Jump tables and 16-bit pointer arrays                      |
| ++p++             | [PETSCII Text](#petscii-text)                                    |        —         | `CHROUT` strings, menus, high-score text                   |
| ++s++             | [Screencode Text](#screencode-text)                              |        —         | Strings copied straight into Screen RAM (e.g. `$0400`)     |
| ++less-than++     | [Lo/Hi Address Table](#split-lohi-hilo-tables)                   |       Yes        | Split pointer tables (low bytes first, high bytes second)  |
| ++greater-than++  | [Hi/Lo Address Table](#split-lohi-hilo-tables)                   |       Yes        | Split pointer tables (high bytes first, low bytes second)  |
| ++comma++         | [Lo/Hi Word Table](#split-lohi-hilo-tables)                      |        —         | Split 16-bit numeric tables (e.g. SID frequency tables)    |
| ++period++        | [Hi/Lo Word Table](#split-lohi-hilo-tables)                      |        —         | Split 16-bit numeric tables stored high-byte first         |
| ++shift+e++       | [External File](#external-file)                                  |        —         | Large binary blobs (SID music, bitmaps) exported to `.bin` |
| ++question-mark++ | [Undefined](#undefined)                                          |        —         | Clearing classifications back to unexplored bytes          |

!!! info "Assembler Directive Conventions"

    Most block types look similar across assemblers, with a few syntax differences:

    - **ACME** prefixes data and fill directives with `!` instead of `.` (`!byte`, `!word`, `!fill`, `!binary`).
    - **KickAssembler** uses `//` for comments instead of `;`.
    - **ca65** emits `.res N, $XX` for byte fill runs instead of `.fill` or `!fill`.

    Multi-assembler tabs appear below only where directives differ (text encodings, external binaries, and scopes).

---

## Code & Flow Analysis

### Disassemble Address (Flow Analysis)

**Shortcut:** ++d++

Traces execution from the cursor across 6502 branches, jumps, and `JSR` calls, turning reachable code into **Code** blocks. Prefer ++d++ over ++c++ on unknown code because flow analysis skips data tables between subroutines.

!!! note "Where Tracing Stops"

    Tracing stops at `RTS`, `RTI`, `JMP`, disabled illegal opcodes, and Address Region boundaries. Later bytes stay unexplored until another jump reaches them.

### Code

**Shortcut:** ++c++

Decodes the selected byte range directly as MOS 6502/6510 instructions without following branches beyond the selection. Use this when jump tables or self-modifying code jump into a block that flow analysis missed.

```ca65 title="64tass / ca65"
lda #$00
sta a_D020
```

---

## Data & Pointer Blocks

### Data Byte

**Shortcut:** ++b++

Formats bytes as 8-bit hex values for graphics bytes, lookup tables, and 8-bit variables.

```ca65 title="64tass / ca65"
.byte $80, $40, $a2, $ff
```

!!! note "Fill Run Threshold"

    When identical bytes meet the **Fill run threshold** in [Document Settings](settings.md) (default `8`), Regenerator 2000 collapses them into one fill directive:

    | Assembler                  | Fill Syntax    |
    | :------------------------- | :------------- |
    | **64tass / KickAssembler** | `.fill N, $XX` |
    | **ACME**                   | `!fill N, $XX` |
    | **ca65**                   | `.res N, $XX`  |

### Data Word

**Shortcut:** ++w++

Formats byte pairs as little-endian 16-bit numeric constants without creating labels or cross-references. Use this for numbers, never for pointers.

```ca65 title="64tass / ca65"
.word $1234, $ffaa, $5678, $0000, $abcd
```

### Address

**Shortcut:** ++a++

Formats byte pairs as 16-bit little-endian memory pointers. Unlike **Data Word**, the analyzer resolves every word to a label and adds an `[O]` cross-reference at the target.

```ca65 title="64tass / ca65"
.word a_1234, a_FFAA, a_5678, a_0000, a_ABCD ; (1)!
```

1. Each entry creates or reuses a label at that target address and links it to the **Jump to Operand** picker (++enter++).

---

## Text Blocks

### PETSCII Text

**Shortcut:** ++p++

Decodes bytes as Commodore PETSCII strings for `CHROUT` (`$FFD2`) output and BASIC text. Regenerator 2000 groups contiguous printable runs into quoted strings.

=== "64tass"

    ```ca65
    .encode
    .enc "none"
    .text "hello world"
    .endencode
    ```

=== "ACME"

    ```ca65
    !text "hello world"
    ```

=== "KickAssembler"

    ```ca65
    .encoding "petscii_upper"
    .text "hello world"
    ```

=== "ca65"

    ```ca65
    .byte "hello world"
    ```

### Screencode Text

**Shortcut:** ++s++

Decodes bytes as Commodore video-matrix screen codes for buffers written directly to Screen RAM (such as `$0400` on the C64, where `'A'` is `$01` instead of PETSCII `$41`).

=== "64tass"

    ```ca65
    .encode
    .enc "screen"
    .text "hello world"
    .endencode
    ```

=== "ACME"

    ```ca65
    !scr "hello world"
    ```

=== "KickAssembler"

    ```ca65
    .encoding "screencode_mixed"
    .text "hello world"
    ```

=== "ca65"

    ```ca65
    ; Requires .macpack cbm
    scrcode "hello world"
    ```

---

## Split Lo/Hi & Hi/Lo Tables

6502 programs frequently store 16-bit tables as two separate parallel arrays indexed by `X` or `Y` (`LDA table_lo,X` / `LDA table_hi,X`). Select an **even number of bytes** in Visual Mode and choose one of the split formats:

| Key              | Block Type        | First Half | Second Half | Labels & X-Refs? | Typical Use                                 |
| :--------------- | :---------------- | :--------- | :---------- | :--------------: | :------------------------------------------ |
| ++less-than++    | **Lo/Hi Address** | Low bytes  | High bytes  |       Yes        | Split jump/RTS/pointer tables (low first)   |
| ++greater-than++ | **Hi/Lo Address** | High bytes | Low bytes   |       Yes        | Split jump/RTS/pointer tables (high first)  |
| ++comma++        | **Lo/Hi Word**    | Low bytes  | High bytes  |        —         | Split numeric tables like SID frequencies   |
| ++period++       | **Hi/Lo Word**    | High bytes | Low bytes   |        —         | Split numeric tables stored high-byte first |

Here is how the exact same 8 raw bytes (`$00, $01, $02, $03, $c0, $d1, $e2, $f3`) decode under each split block type:

=== "Lo/Hi Address (<)"

    ```ca65 title="64tass / ca65"
    .byte <a_C000, <a_D101, <a_E202, <a_F303 ; (1)!
    .byte >a_C000, >a_D101, >a_E202, >a_F303
    ```

    1. Pairs `$00`+`$C0` as `$C000`, generating `a_C000` (or reusing any user label) and `[O]` cross-references.

=== "Hi/Lo Address (>)"

    ```ca65 title="64tass / ca65"
    .byte >a_00C0, >a_01D1, >a_02E2, >a_03F3 ; (1)!
    .byte <a_00C0, <a_01D1, <a_02E2, <a_03F3
    ```

    1. Pairs `$00` (high) + `$C0` (low) as `$00C0`, generating `a_00C0` and `[O]` cross-references.

=== "Lo/Hi Word (,)"

    ```ca65 title="64tass / ca65"
    .byte <$C000, <$D101, <$E202, <$F303 ; (1)!
    .byte >$C000, >$D101, >$E202, >$F303
    ```

    1. Keeps `$C000`–`$F303` as raw 16-bit literals with no labels or cross-references.

=== "Hi/Lo Word (.)"

    ```ca65 title="64tass / ca65"
    .byte >$00C0, >$01D1, >$02E2, >$03F3 ; (1)!
    .byte <$00C0, <$01D1, <$02E2, <$03F3
    ```

    1. Pairs `$00` (high) + `$C0` (low) as raw 16-bit literal `$00C0` with no labels.

---

## External Files & Resetting

### External File

**Shortcut:** ++shift+e++

Keeps large binary blobs (SID music, bitmaps) out of `.asm`. Export writes `{base}_{start}_{end}.bin` (`{base}_r{id}_{start}_{end}.bin` in relocated regions) and emits an include directive:

=== "64tass"

    ```ca65
    .binary "export_1000_1007.bin"
    ```

=== "ACME"

    ```ca65
    !binary "export_1000_1007.bin"
    ```

=== "KickAssembler"

    ```ca65
    .import binary "export_1000_1007.bin"
    ```

=== "ca65"

    ```ca65
    .incbin "export_1000_1007.bin"
    ```

### Undefined

**Shortcut:** ++question-mark++

Clears manual block classifications back to unexplored single-byte lines:

```ca65 title="64tass / ca65"
.byte $00
.byte $ca
.byte $ff
```

---

## Immediate Mode Helpers

### Cycle Immediate Operand Formats

**Shortcuts:** ++i++ (forward) · ++shift+i++ (backward)

Cycles the immediate operand under the cursor across number bases (for example, binary for bitmasks or decimal for counters):

| Disassembly Output | Format              |
| :----------------- | :------------------ |
| `lda #$d2`         | Hexadecimal         |
| `lda #~$2d`        | Inverse Hexadecimal |
| `lda #210`         | Decimal             |
| `lda #-46`         | Inverse Decimal     |
| `lda #%11010010`   | Binary              |
| `lda #~%00101101`  | Inverse Binary      |

### Pack Lo/Hi or Hi/Lo Immediate Addresses

**Shortcuts:** ++open-bracket++ (Lo/Hi) · ++close-bracket++ (Hi/Lo)

Links two separate 8-bit immediate loads (`LDA`, `LDX`, or `LDY`) into a single 16-bit symbolic pointer reference (`#<label` and `#>label`).

For example, to turn the raw bytes loading an IRQ vector at `$1480` into a symbolic reference, select lines 1–3 in Visual Mode and press ++open-bracket++:

=== "Before (Select lines 1–3, press [)"

    ```ca65 hl_lines="1-3"
    lda #$80        ; $80 is the low byte of $1480
    sta $0314
    lda #$14        ; $14 is the high byte of $1480
    sta $0315

    ; IRQ handler at $1480
    rti
    ```

=== "After (Linked to p_1480)"

    ```ca65 hl_lines="1 3"
    lda #<p_1480 ; (1)!
    sta $0314
    lda #>p_1480
    sta $0315

    p_1480
    rti
    ```

    1. Regenerator 2000 creates `p_1480` (or reuses an existing label) and replaces both immediates with `#<` / `#>`.

To revert, press ++u++ to undo the command or press ++i++ on either instruction to cycle back to hex.

---

## Organization Tools

Use comments, scopes, splitters, and collapsing to keep large disassemblies navigable.

### Comments

- **Side Comment (++semicolon++):** Appears inline to the right of an instruction or data directive.
- **Line Comment (++colon++):** Appears on dedicated lines above the address. Use ++shift+enter++, `Alt+Enter`, or `Ctrl+Enter` for newlines, and ++alt+minus++, ++alt+equal++, or ++alt+backslash++ for divider lines.

!!! note "Line Comments Split Tables"

    Adding a line comment inside a grouped `Address` or `Word` block also splits the table at that address.

### Scopes

**Shortcuts:** ++r++ (create on unscoped code, or edit inside a scope) · ++delete++ (delete at boundary) · ++alt+up++ / ++alt+down++ (nudge boundary)

Scopes wrap existing blocks in a lexical namespace so subroutines can reuse short local names (like `l00` or `loop`) without global collisions.

Press ++r++ on an unscoped instruction (or across a Visual selection) to create a scope. Press ++r++ again on or inside a scope to open **Edit Routine (Scope)**. You can rename its start label, adjust its inclusive **Start Address** and **End Address**, or delete the scope.

!!! note "Non-Destructive Grouping"

    Scopes do not modify block types. They wrap the underlying Code or Data blocks inside native assembler scope directives on export.

=== "64tass"

    Places the scope label immediately before `.block` / `.bend`:

    ```ca65
    my_routine
        .block
        lda #$00
        beq l00
        bne l11
    l00
        sta $d020
    l11
        rts
        .bend

        jsr my_routine
        jmp my_routine.l00
    ```

=== "ACME"

    ACME does **not** support lexical scopes in Regenerator 2000 exports. The exporter omits scope wrappers when ACME is active.

=== "KickAssembler"

    Wraps scopes in `{` and `}` with the label above the opening brace:

    ```ca65
    my_routine:
    {
        lda #$00
        beq l00
        bne l11
    l00:
        sta $d020
    l11:
        rts
    }

        jsr my_routine
        jmp my_routine.l00
    ```

=== "ca65"

    Maps scopes to `.proc` / `.endproc` (unnamed scopes use `unnamed_scope_<addr>`, or `unnamed_scope_r<id>_<addr>` in relocated regions):

    ```ca65
        .proc my_routine
        lda #$00
        beq l00
        bne l11
    l00:
        sta $d020
    l11:
        rts
        .endproc

        jsr my_routine
        ; ca65 is single-pass: external jumps into a scope require
        ; the target label to be defined before the jump.
        jmp my_routine::l00
    ```

### Splitters and Auto-Merging

**Shortcut:** ++pipe++

By default, Regenerator 2000 automatically merges adjacent blocks that share the exact same **Block Type**.

```mermaid
graph LR
    A["`Byte Block A
    $1000–$1FFF`"] -->|Auto-Merge| M["`Merged Byte Block
    $1000–$2FFF`"]
    B["`Byte Block B
    $2000–$2FFF`"] --> M
```

Press ++pipe++ at an address to place a **Splitter**. It draws a separator line and prevents the auto-merger from combining blocks across that boundary:

```mermaid
graph LR
    A["`Lo/Hi Table 1
    $C000–$C0FF`"] --- S(("Splitter |")) --- B["`Lo/Hi Table 2
    $C100–$C1FF`"]
```

!!! important "Always Split Adjacent Lo/Hi and Hi/Lo Tables"

    Split tables compute their midpoint (`lo` vs `hi` half) from the **total length of the block**. If two adjacent `Lo/Hi` tables merge, their paired 16-bit addresses break. Insert a splitter (++pipe++) between them.

### Collapsing Blocks

**Shortcut:** ++ctrl+k++

Folds a large data table or finished subroutine into one summary line in the TUI without modifying exported `.asm` output:

=== "Disassembly View"

    ```ca65 title="Expanded"
    a_1000  .byte $01, $02, $03, $04, $05, $06, $07, $08
            .byte $09, $0a, $0b, $0c, $0d, $0e, $0f, $10
    ```

    ```ca65 title="Collapsed (Ctrl+K)"
    a_1000  ; Collapsed Byte block from $1000-$100F
    ```

=== "Blocks View"

    A `+` marker highlights collapsed ranges in the Blocks pane:

    ```text
      $0900-$09FF [Code]
    + $1000-$100F [Byte]
      $1010-$11FF [Code]
    ```

---

## Address Regions & Relocated Code

**Shortcut:** ++shift+r++ (create, edit, or delete)

Retro 6502 binaries often embed code or data at one physical offset while running it at another address (overlays, zero-page routines, drive code, or padding). **Address Regions** map file byte spans `[file_start, file_end)` independently of the base load address.

Press ++shift+r++ (**Edit -> Relocate (Pseudo-PC)...**) on a selection. Creation locks the physical **Range** and asks for **Runtime Origin**, **Name**, and **Isolate**. Editing lets you modify **Start Address**, **End Address** (including `+$XXXX` beyond `$FFFF`), or delete the region.

### Region Modes

| Mode                | Behavior                                                                                                                                      |
| :------------------ | :-------------------------------------------------------------------------------------------------------------------------------------------- |
| **Relocated**       | Decodes bytes at `runtime_origin` instead of `base_origin + offset` and wraps exported assembly in the assembler's pseudo-PC directive.       |
| **Non-Addressable** | Marks header or padding bytes with no 16-bit address (`----` in the address column) and emits raw `.byte` lines (via `.dis65` import or MCP). |

### Cross-Assembler Directives

=== "64tass"

    ```ca65
    stub_src
    .logical $0334
        lda #$01
        jmp $034a
    .endlogical
    ```

=== "ACME"

    ```ca65
    stub_src
    !pseudopc $0334 {
        lda #$01
        jmp $034a
    }
    ```

=== "KickAssembler"

    ```ca65
    stub_src:
    .pseudopc $0334 {
        lda #$01
        jmp $034a
    }
    ```

=== "ca65"

    ```ca65
    stub_src:
    .org $0334
        lda #$01
        jmp $034a
    .reloc
    .org $1880
    ```

### Region Options & Disambiguation

- **Pre-Label:** Optional label at the physical source address outside the pseudo-PC block for copy loops (`lda stub_src,x`). Relocated regions automatically receive an auto-generated Pre-Label (with cross-references) whenever external code or data references their physical start address. Press ++l++ on the Pre-Label or opening directive line to set a custom name. Clear it to restore the auto-generated label while still referenced.
- **Isolate (Disallow Inward & Outward):** Enables both `disallow_inward` and `disallow_outward`. External references stay in a separate namespace so host labels do not collide with secondary-CPU code (like 1541 drive firmware). Set these flags separately via `.dis65` or MCP.
- **Target Region Pin:** Pin an overlaid call or pointer to `Base Space` or a region via `.dis65` import or MCP (`r2000_set_target_region`). Analysis and X-Refs then resolve deterministically.
