---
icon: material/compass-outline
description: Step-by-step guided walkthrough from loading a raw Commodore binary to labeling routines, inspecting graphics, debugging in VICE, and exporting assembly.
---

# Guided Tutorial

This walkthrough covers a full reverse-engineering session in **Regenerator 2000**, from opening a raw binary to exporting verified assembly.

!!! tip "Prerequisites"

    Install Regenerator 2000 and keep any Commodore 8-bit `.prg` file handy.

Reverse engineering works best in short passes: inspect a slice, mark code or data, label what you learn, and follow the next jump.

---

## Phase 1: Open and Navigate

Start Regenerator 2000 on your binary:

```bash
regenerator2000 my_game.prg
```

For raw binaries, `.prg` files, and cartridges, the **Import Context** dialog opens first. Check or change **System**, **Format**, **Origin**, and **Entry Point**. Cartridge headers (`CBM80`, `Ultimax`, `A0CBM`, `CBM`) mark vectors and signatures on load. After you press ++enter++, the **Disassembly View** opens:

![Disassembly View](regenerator2000_disassembly_screenshot.png)

/// caption
Disassembly View with control-flow arrows, Address Region rails, decoded instructions, auto-labels, and comments.
///

- **Grey lines**: Unexplored (`Undefined`) bytes waiting for classification.
- **Highlighted instructions**: Decoded 6502 code (unreferenced code blocks dim slightly for contrast).
- **Left margin**: Jump/branch arrows, Address Region rails, and `$XXXX` memory addresses.

### Essential Navigation

- **Move and Page:** Press ++up++ / ++down++ (++j++ / ++k++), or ++page-up++ / ++page-down++ (++ctrl+u++ / ++ctrl+d++). Jump to unexplored blocks with ++ctrl+n++ / ++ctrl+shift+n++ (or ++alt+n++ / ++alt+shift+n++).
- **Jump to Address:** Press ++ctrl+g++, enter hex like `c000`, and press ++enter++.
- **Follow Control Flow:** Double-click an instruction line or press ++enter++ on any `JMP`, `JSR`, branch, or pointer. Multi-target tables open a picker.
- **Jump Back:** Press ++backspace++ to retrace your navigation history.

### Auto-Analysis

When auto-analysis is active in [Settings](settings.md), Regenerator 2000 traces reachable flow from entry points on load. It creates typed labels (`s_`, `j_`, `b_`), builds cross-references, and resolves system KERNAL and register names. Press ++ctrl+a++ anytime to rerun it after structural edits. See [Analysis & Labels](analysis.md) for all prefix rules.

---

## Phase 2: Defining Code and Data

### Disassembling Code (++d++)

Unexplored regions appear as single raw byte lines (`$C000  A9 00 85 D0 ...`). Put your cursor on a suspected entry point and press ++d++. Flow analysis follows branches and `JSR` calls until hitting invalid opcodes or returns (`RTS`/`RTI`), skipping data tables between subroutines.

### Converting Data with Visual Mode (++shift+v++)

When raw tables or graphics appear as instructions or `BRK` padding, convert them back to data:

1. Press ++shift+v++ to start **Visual Mode**, then highlight the range with ++up++ / ++down++ (or ++j++ / ++k++).
2. Press ++b++ for **Bytes** (`.byte $00, $01...`), ++w++ for **Words** (`.word $1000...`), ++a++ for **Addresses**, ++p++ for **PETSCII**, or ++s++ for **Screencode** text.
3. Press ++escape++ anytime to cancel selection without changes.

!!! tip "When to Use Visual Mode"

    - Mark sprite and charset blocks as **Bytes** (++b++).
    - Select an even byte range for **Lo/Hi** (++less-than++) or **Hi/Lo** (++greater-than++) split address tables.
    - Convert embedded menus or high-score strings to **PETSCII** (++p++) or **Screencode** (++s++).

---

## Phase 3: Labels and Cross-References

Replacing hex addresses with clear names makes callers readable across the whole binary:

1. Put your cursor on `$C015` (or any label or operand) and press ++l++.
2. Type `main_loop` and press ++enter++.

Every instruction referencing `$C015` now reads `JMP main_loop`.

!!! tip "Local vs. Global Labels"

    Inside the label dialog, press ++tab++ to focus the scope checkbox and ++space++ to toggle **Local** vs. **Global**. Use local labels for short loop targets inside a subroutine.

### Inspecting X-Refs & Symbols

- **Inline X-Refs:** Read the trailing `; x-ref: $0820, $0850` comments on referenced lines.
- **Find References (++ctrl+x++):** Lists callers with typed badges (`[R]`, `[W]`, `[R/W]`, `[C]`, `[J]`, `[O]`). Filter by kind (`All`, `Read`, `Write`, `Call`, `Jump`, `Offset`) and jump with ++enter++ or double-click.
- **Go to Symbol (++ctrl+p++):** Type any part of a label name or hex address (such as `d020` or `$1000`) to filter and jump straight to it.

---

## Phase 4: Comments & Bookmarks

=== "Side Comments (`;`)"

    Press ++semicolon++ to attach a short inline note to the right of an instruction:

    ```ca65
    inc $d020 ; Update border color flash
    ```

=== "Line Comments (`:`)"

    Press ++colon++ to insert a block header above an address:

    ```ca65
    ; === INIT SCREEN ===
    lda #$00
    ```

    Use ++shift+enter++, `Alt+Enter`, or `Ctrl+Enter` for newlines. Inside the dialog, press ++alt+minus++, ++alt+equal++, or ++alt+backslash++ for `---`, `===`, or `-=-` divider bars.

=== "Bookmarks (Ctrl+B)"

    - Press ++ctrl+b++ to toggle a bookmark at the current address.
    - Press ++ctrl+shift+b++ (or ++alt+b++) to open the **Bookmarks** dialog and jump between saved spots.

    Regenerator 2000 saves all bookmarks inside `.regen2000proj`.

---

## Phase 5: Searching

=== "Vim Search (/)"

    Press ++slash++, type a query, and press ++enter++ to search labels, instructions, and comments. Use `Ctrl+U` (clear), `Ctrl+W` (delete word), and `Up` (recall last query). The status bar shows match counts (`Found 'lda' (2/3)`). Step with ++n++ and ++shift+n++.

=== "Search Dialog (Ctrl+F)"

    Press ++ctrl+f++ for structured searches with six toggleable filters:

    - **Labels** (`Alt+L`), **Comments** (`Alt+C`), and **Instructions** (`Alt+I`)
    - **Hex bytes** (`Alt+H`): Searches raw bytes like `A9 00 8D` (supports `??` single-byte wildcards).
    - **Text (PETSCII, Screencode)** (`Alt+T`): Finds encoded strings in memory.
    - **Regex mode** (`Alt+R`): Matches the query as a regular expression.

    Press `Enter` for forward search or `Shift+Enter` for reverse search, then step through matches with ++f3++ / ++shift+f3++.

---

## Phase 6: Graphics & Data Views

Switch to any companion view in the right pane (++tab++ moves focus between panes) to visually spot non-code regions:

=== "Hexdump (Alt+2)"

    ![Hexdump View](regenerator2000_hexdump_screenshot.png){ loading=lazy }

    /// caption
    Byte-value color highlighting (`$00` dim, `$FF` bright) makes tables and strings stand out. Press ++m++ to cycle PETSCII/Screencode decoding.
    ///

=== "Sprites (Alt+3)"

    ![Sprites View](regenerator2000_sprites_screenshot.png){ loading=lazy }

    /// caption
    Previews 64-byte chunks as 24×21 sprites. Press ++m++ to toggle multicolor mode and ++b++ to mark sprite blocks as Byte blocks.
    ///

=== "Charset (Alt+4)"

    ![Charset View](regenerator2000_charset_screenshot.png){ loading=lazy }

    /// caption
    Scans memory as 8×8 character tiles in high-res or multicolor mode (++m++) to locate custom fonts.
    ///

=== "Bitmap (Alt+5)"

    ![Bitmap View](regenerator2000_bitmap_screenshot.png){ loading=lazy }

    /// caption
    Renders 320×200 or 160×200 bitmaps with selectable Screen RAM overlays (++s++ / ++shift+s++ or ++x++ for `+8000`).
    ///

!!! tip "Syncing Views"

    When view sync is active in [Settings](settings.md), moving in the Disassembly View keeps the active right pane aligned to the same address.

---

## Phase 7: Address Regions, Scopes, Splitters & Collapsed Blocks

![Blocks View](regenerator2000_blocks_screenshot.png){ loading=lazy }

/// caption
The Blocks View (Alt+1) maps every Code, Data, Undefined, Address Region, and Scope span across your binary.
///

### Relocated Code (++shift+r++)

Some binaries embed code copied to another runtime address (such as `$0334`, Zero Page, or 1541 drive RAM). Select the embedded bytes in Visual Mode (++shift+v++) and press ++shift+r++ to define a relocated **Address Region**. Enable **Isolate** for secondary-CPU code. Referenced physical starts get automatic pre-labels (`f_`/`p_`/`a_`) and X-Refs. Press ++l++ on the region banner to set a custom name (see [Address Regions](blocks.md#address-regions-relocated-code)).

### Scopes (++r++)

Press ++r++ on a line or Visual selection to wrap a routine in a lexical scope. Scopes emit `.block`/`.bend` (64tass), `.proc`/`.endproc` (ca65), or `{`/`}` (KickAssembler) to isolate local labels. Press ++r++ inside an existing scope to rename, resize, or delete it, or press ++delete++ at a scope boundary.

### Splitters

Regenerator 2000 merges adjacent blocks of the same type. Press ++pipe++ at a boundary address to insert a **splitter** so consecutive tables (especially **Lo/Hi** or **Hi/Lo** tables) stay separate. Line comments (++colon++) also split adjacent Address and Word tables.

### Collapsing Blocks

Press ++ctrl+k++ to fold a large data table or finished subroutine into a single summary line in the TUI. Exported `.asm` output stays unchanged.

---

## Phase 8: Saving & Exporting

- **Save Project (++ctrl+s++):** Saves binary, annotations, regions, scopes, enums, bookmarks, and settings atomically to `.regen2000proj` (creates `.v1.bak` on v1 upgrade). Undo history is per-session.
- **Export ASM (++ctrl+e++):** Writes assembly for **64tass**, **ACME**, **KickAssembler**, or **ca65** (pick your assembler and fill-run threshold in **Document Settings**, ++alt+d++).

For build scripts and CI pipelines, export or check parity from the command line in headless mode:

```bash
# Export to ASM or interactive HTML
regenerator2000 --headless --export-asm output.asm my_game.regen2000proj
regenerator2000 --headless --export-html output.html my_game.regen2000proj

# Override target assembler and verify byte-identical roundtrip assembly
regenerator2000 --headless --assembler acme --export-asm output.asm my_game.regen2000proj
regenerator2000 --verify my_game.regen2000proj
```

---

## Phase 9: Live Debugging with VICE

![Debugger View](regenerator2000_debugger_screenshot.png){ loading=lazy }

/// caption
Live Debugger View (Alt+6) showing CPU registers, stack, VIC-II/CIA hardware chips, breakpoints, and live PC disassembly.
///

1. Start VICE with its binary monitor enabled and start Regenerator 2000 on the **exact same binary**:

    ```bash
    x64 -binarymonitor my_game.prg
    regenerator2000 --vice localhost:6502 my_game.prg
    ```

    *(Or use **Debugger → Connect to VICE...**, which remembers your last address. A `VICE` badge appears in the menu bar while connected.)*

2. Regenerator 2000 opens and focuses the Debugger pane (toggle with ++alt+6++ / ++ctrl+6++).
3. Toggle breakpoints (++f2++ / ++shift+f2++) or watchpoints (++f6++), resume with ++f9++, or run to cursor (++f4++). Step with ++f7++ (Into), ++f8++ (Over), or ++shift+f8++ (Out), and update labels and comments as you inspect live state.

!!! warning "Keep Binaries Identical"

    VICE and Regenerator 2000 must load the exact same `.prg`. Mismatched binaries misalign PC addresses and breakpoints.

---

## Phase 10: AI-Assisted Analysis (MCP)

Start Regenerator 2000 with `--mcp-server` and point Claude Code or Antigravity at `http://127.0.0.1:3000/mcp`. Your assistant can then decode BASIC headers, classify blocks, trace routines, and rename variables inside your live TUI. See [MCP Integration](mcp.md) for setup and skills.

---

## Next Steps

- [Keyboard Shortcuts](keyboard_shortcuts.md) for all shortcuts by pane and mode.
- [Block Types and Helpers](blocks.md) for block directives and immediate helpers.
- [Live Debugger (VICE)](debugger.md) for memory dumps, chip registers, and watchpoints.
- [MCP Integration](mcp.md) for AI agent setup.
