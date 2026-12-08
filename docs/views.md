---
icon: material/eye-outline
description: "Explore the workspace views: Disassembly, Blocks, Hexdump, Sprites, Charset, Bitmap, and the live VICE Debugger pane."
---

# Views

Regenerator 2000 splits the workspace into **Disassembly View** (left) and a companion pane (right): **Blocks**, **Hexdump**, **Sprites**, **Charset**, **Bitmap**, or **Debugger**. Press ++tab++ to switch panes. Narrow terminals clamp the right pane so Disassembly stays readable.

- **Top Menu Bar:** Shows `MCP :<port>`, `VICE: RUN` / `VICE: PAUSED`, and update badges when active (hides them on narrow screens). Disables empty `Edit -> Undo` and `Redo`.
- **Status Bar & Window Title:** Shows action feedback (`Undone: Set Label`), inline `/` search, match counts (`Found 'lda' (2/3, wrapped)`), address details, and `File: <name>*`. Syncs the terminal window title with the file and `*` dirty state, and clears it on exit.

All scrollable views share standard cursor navigation:

| Action                 | Shortcut                                               |
| :--------------------- | :----------------------------------------------------- |
| **Move Cursor**        | ++up++ / ++down++ / ++j++ / ++k++                      |
| **Page Up / Down**     | ++page-up++ / ++page-down++ or ++ctrl+u++ / ++ctrl+d++ |
| **Start / End**        | ++home++ / ++end++                                     |
| **Jump to Item / End** | number + ++shift+g++                                   |
| **Switch Pane**        | ++tab++                                                |

---

## Disassembly View

The **Disassembly View** is your primary workspace for decoding instructions, defining data blocks, adding comments, and tracing control flow:

- **Control-Flow Margin:** Draws jump and branch arrows, nests outer Address Region rails (`╔═`/`║`/`╚═`) around inner lexical Scope brackets (`┌─`/`│`/`└─`), and dims unreferenced code blocks.
- **Interactive Minimap:** Shows block classification and Address Region markers across the binary below the menu bar. Click anywhere on it to jump there.
- **Double-Click Navigation:** Double-click an instruction with an operand to follow it (`Jump to Operand`). Double-click a collapsed block row to expand it.

![Disassembly View](regenerator2000_disassembly_screenshot.png)

/// caption
Split workspace with the Disassembly View on the left and the Hexdump companion pane on the right.
///

### Column Anatomy

![Disassembly Only](regenerator2000_disassembly_only.png){ loading=lazy }

/// caption
Column breakdown (`a`–`h`) in the Disassembly View.
///

`a` — **Line number**
: Decimal row index used for line-number jumps.

`b` — **Flow arrows**
: Jump and branch paths rendered along the left margin.

`c` — **Address**
: Hexadecimal memory address (`$XXXX`), or `----` followed by a `+$XXXX` file offset inside non-addressable regions.

`d` — **Raw bytes**
: Hexadecimal machine bytes for the instruction or data row.

`e` — **Label**
: Optional symbol with auto-prefix (`s_`, `j_`, `a_`, etc.). See [Analysis — Label Prefixes](analysis.md#label-prefixes).

`f` — **Mnemonic**
: Decoded 6502 instruction or assembler directive.

`g` — **Operand**
: Target address, immediate constant, enum constant, or data values.

`h` — **Side comment**
: Inline user comment, system register note, or `; x-ref:` callers.

/// details | Disassembly View Keyboard Shortcuts
type: tip

| Action                                      | Shortcut                            |
| :------------------------------------------ | :---------------------------------- |
| **Disassemble Address (flow analysis)**     | ++d++                               |
| **Convert to Code**                         | ++c++                               |
| **Convert to Byte**                         | ++b++                               |
| **Convert to Word**                         | ++w++                               |
| **Convert to Address**                      | ++a++                               |
| **Convert to PETSCII Text**                 | ++p++                               |
| **Convert to Screencode Text**              | ++s++                               |
| **Convert to External File**                | ++shift+e++                         |
| **Convert to Undefined**                    | ++question-mark++                   |
| **Set Lo/Hi Address Table**                 | ++less-than++                       |
| **Set Hi/Lo Address Table**                 | ++greater-than++                    |
| **Set Lo/Hi Word Table**                    | ++comma++                           |
| **Set Hi/Lo Word Table**                    | ++period++                          |
| **Routine (Scope)**                         | ++r++                               |
| **Relocate (Pseudo-PC)**                    | ++shift+r++                         |
| **Remove Scope / Exclude External Address** | ++delete++                          |
| **Nudge Scope Boundary**                    | ++alt+up++ / ++alt+down++           |
| **Set Label**                               | ++l++                               |
| **Set Symbolic Offset**                     | ++o++                               |
| **Increment/Decrement Symbolic Offset**     | ++plus++ / ++minus++                |
| **Add Side Comment**                        | ++semicolon++                       |
| **Add Line Comment**                        | ++colon++                           |
| **Next/Prev Immediate Format**              | ++i++ / ++shift+i++                 |
| **Apply Enum**                              | ++e++                               |
| **Pack Lo/Hi Address**                      | ++open-bracket++                    |
| **Pack Hi/Lo Address**                      | ++close-bracket++                   |
| **Toggle Visual Mode**                      | ++shift+v++                         |
| **Select Text**                             | ++shift+up++ / ++shift+down++       |
| **Clear Selection**                         | ++escape++                          |
| **Toggle Splitter**                         | ++pipe++                            |
| **Toggle Collapsed Block**                  | ++ctrl+k++                          |
| **Toggle Bookmark**                         | ++ctrl+b++                          |
| **List Bookmarks**                          | ++ctrl+shift+b++ or ++alt+b++       |
| **Analyze**                                 | ++ctrl+a++                          |
| **Jump to Address**                         | ++ctrl+g++ or ++alt+g++             |
| **Jump to Line**                            | ++ctrl+shift+g++ or ++alt+shift+g++ |
| **Jump to Line / End of File**              | number + ++shift+g++                |
| **Jump to Operand**                         | ++enter++                           |
| **Jump Back (History)**                     | ++backspace++                       |
| **Next Unexplored Block**                   | ++ctrl+n++ or ++alt+n++             |
| **Prev Unexplored Block**                   | ++ctrl+shift+n++ or ++alt+shift+n++ |
| **Vim Search**                              | ++slash++                           |
| **Search Dialog**                           | ++ctrl+f++                          |
| **Find Next**                               | ++n++ or ++f3++                     |
| **Find Previous**                           | ++shift+n++ or ++shift+f3++         |
| **Go to Symbol**                            | ++ctrl+p++                          |
| **Find Cross References**                   | ++ctrl+x++                          |

///

### Jump to Operand

Press ++enter++ (or **Jump → Jump to Operand**) in the Disassembly View to follow an operand:

- **Single target (`1`):** Jumps immediately and saves history (++backspace++ returns). Works on instructions with an address, branch, or `#<`/`#>` label operand, redirected external equates, and single-target `Address` or split-table rows.
- **Multiple distinct targets (`2+`):** Opens the **Jump to Operand** picker (`Jump to Operand from $XXXX`) for multi-entry **Address** rows and split address tables (`.byte <...` / `.byte >...`). Entries appear left to right and deduplicate by resolved address. When relocated overlays share an address, pickers (**Jump to Operand**, **Go to Symbol**, **Find References**, **Bookmarks**) show space badges (`R1`, `R2`, `Base`). Press ++ctrl+g++ to jump directly to a region pre-label.
- **No navigable target (`0`):** Shows `"No valid operand to jump to"` in the status bar.

_(For incoming `; x-ref:` callers instead of outgoing operands, press ++ctrl+x++ for **Find Cross References**.)_

/// details | Picker Dialog Controls
type: info

The modal shows `Jump to Operand from $XXXX` (with `[current/total]` if scrollable), `[1]`–`[9]` hotkey badges, `$XXXX` target addresses, operand text, and disassembly previews (or `(out of range)` for external targets):

- **Move Selection:** ++up++ / ++k++, ++down++ / ++j++ (wraps at ends), ++page-up++ / ++page-down++, ++home++ / ++end++, or mouse wheel.
- **Jump:** Press `1`–`9` for targets 1–9, press ++enter++ on the active row, or left-click any row.
- **Cancel:** Press ++escape++, click `[x]`, or click outside the modal.
///

---

## Blocks View

Toggle with ++alt+1++ (or ++ctrl+1++). Shows your project's layout in active theme colors: **Code**, **Data**, **Undefined**, **Scopes**, and **Collapsed blocks** (`+`). Both **Address Regions** (`Region #N` / `[NA]`) and standalone **Scopes** nest child blocks under tree rails. Click or press ++enter++ to jump to Disassembly.

![Blocks View](regenerator2000_blocks_screenshot.png){ loading=lazy }

| Action                     | Shortcut                |
| :------------------------- | :---------------------- |
| **Toggle view**            | ++alt+1++ or ++ctrl+1++ |
| **Toggle Collapsed Block** | ++ctrl+k++              |
| **Jump to Disassembly**    | ++enter++               |

---

## Hexdump View

Press ++alt+2++ (or ++ctrl+2++) to cycle **16-byte wide → 8-byte narrow → hidden**. Bytes use a value-based color palette (inspired by [Color-code your bytes](https://simonomi.dev/blog/color-code-your-bytes/)) alongside live PETSCII or Screencode text decoding (++m++ / ++shift+m++).

=== "16-byte hexdump"

    ![Hexdump 16-byte View](regenerator2000_hexdump_screenshot.png){ loading=lazy }

=== "8-byte hexdump"

    ![Hexdump 8-byte View](regenerator2000_hexdump_narrow_screenshot.png){ loading=lazy }

![Hexdump Only](regenerator2000_hexdump_only.png){ loading=lazy }

/// caption
Hexdump columns: `a` row address · `b` 8/16 raw hex bytes · `c` Screencode/PETSCII text preview.
///

| Action                                             | Shortcut                                                         |
| :------------------------------------------------- | :--------------------------------------------------------------- |
| **Cycle view** _(16-byte, 8-byte, hidden)_         | ++alt+2++ or ++ctrl+2++                                          |
| **Column Navigation**                              | ++left++ / ++right++ / ++h++ / ++l++                             |
| **Toggle Visual Mode**                             | ++shift+v++                                                      |
| **Select Bytes**                                   | ++shift+up++ / ++shift+down++ / ++shift+left++ / ++shift+right++ |
| **Clear Selection**                                | ++escape++                                                       |
| **Convert to Byte**                                | ++b++                                                            |
| **Next / Prev Text Mode** _(Screencode / PETSCII)_ | ++m++ / ++shift+m++                                              |
| **Jump to Disassembly**                            | ++enter++                                                        |

---

## Sprites View

Press ++alt+3++ (or ++ctrl+3++) to cycle **2-sprites wide → 1-sprite narrow → hidden**. Renders 64-byte chunks as 24×21 hardware sprites in single-color or multicolor mode (++m++).

=== "2-sprites view"

    ![Sprites 2-sprites View](regenerator2000_sprites_screenshot.png){ loading=lazy }

=== "1-sprite view"

    ![Sprites 1-sprite View](regenerator2000_sprites_narrow_screenshot.png){ loading=lazy }

| Action                                         | Shortcut                                                         |
| :--------------------------------------------- | :--------------------------------------------------------------- |
| **Cycle view** _(2-sprites, 1-sprite, hidden)_ | ++alt+3++ or ++ctrl+3++                                          |
| **Column Navigation** _(2-sprites mode)_       | ++left++ / ++right++ / ++h++ / ++l++                             |
| **Toggle Visual Mode**                         | ++shift+v++                                                      |
| **Select Sprites**                             | ++shift+up++ / ++shift+down++ / ++shift+left++ / ++shift+right++ |
| **Clear Selection**                            | ++escape++                                                       |
| **Convert to Byte**                            | ++b++                                                            |
| **Toggle Multicolor**                          | ++m++                                                            |
| **Jump to Disassembly**                        | ++enter++                                                        |

---

## Charset View

Press ++alt+4++ (or ++ctrl+4++) to cycle **8-chars wide → 4-chars narrow → hidden**. Renders memory as 8×8 character tiles in high-resolution or multicolor mode (++m++) to spot custom fonts.

=== "8-chars view"

    ![Charset 8-chars View](regenerator2000_charset_screenshot.png){ loading=lazy }

=== "4-chars view"

    ![Charset 4-chars View](regenerator2000_charset_narrow_screenshot.png){ loading=lazy }

| Action                                      | Shortcut                                                         |
| :------------------------------------------ | :--------------------------------------------------------------- |
| **Cycle view** _(8-chars, 4-chars, hidden)_ | ++alt+4++ or ++ctrl+4++                                          |
| **Column Navigation**                       | ++left++ / ++right++ / ++h++ / ++l++                             |
| **Toggle Visual Mode**                      | ++shift+v++                                                      |
| **Select Characters**                       | ++shift+up++ / ++shift+down++ / ++shift+left++ / ++shift+right++ |
| **Clear Selection**                         | ++escape++                                                       |
| **Convert to Byte**                         | ++b++                                                            |
| **Toggle Multicolor**                       | ++m++                                                            |
| **Jump to Disassembly**                     | ++enter++                                                        |

---

## Bitmap View

Press ++alt+5++ (or ++ctrl+5++) to toggle full-screen 320×200 / 160×200 bitmap rendering.

![Bitmap View](regenerator2000_bitmap_screenshot.png){ loading=lazy }

!!! note "Automatic Pixel Graphics Detection"

    Regenerator 2000 detects **Kitty**, **iTerm2**, and **Sixel** terminal protocols at startup and falls back cleanly to Unicode halfblocks when unsupported.

![Bitmap Only](regenerator2000_bitmap_only.png){ loading=lazy }

/// caption
Bitmap View elements: `a` mode & terminal renderer · `b` bitmap & Screen RAM addresses · `c` rendered canvas · `d` Screen RAM selector.
///

| Action                                | Shortcut                      |
| :------------------------------------ | :---------------------------- |
| **Toggle view**                       | ++alt+5++ or ++ctrl+5++       |
| **Toggle Visual Mode**                | ++shift+v++                   |
| **Select Bitmaps**                    | ++shift+up++ / ++shift+down++ |
| **Clear Selection**                   | ++escape++                    |
| **Convert to Byte**                   | ++b++                         |
| **Toggle Multicolor**                 | ++m++                         |
| **Next / Previous Screen RAM**        | ++s++ / ++shift+s++           |
| **Screen RAM after Bitmap (`+8000`)** | ++x++                         |
| **Jump to Disassembly**               | ++enter++                     |

---

## Debugger View

Press ++alt+6++ (or ++ctrl+6++) to toggle the live [VICE](https://vice-emu.sourceforge.io/) debugger panel. It shows connection state, stop reason, live disassembly around `PC`, and a 64-byte Memory Dump (++m++). It also shows CPU registers, stack top (`$0100`–`$01FF`), breakpoints, watchpoints, hardware vectors, and platform chip registers with change highlights after every step.

![Debugger View](regenerator2000_debugger_screenshot.png){ loading=lazy }

![Debugger Only](regenerator2000_debugger_screenshot_only.png){ loading=lazy }

/// caption
Single-column Debugger View (wide terminals arrange Stack and Hardware Registers side-by-side).
///

See [Live Debugger (VICE)](debugger.md) for connection instructions and full details.

| Action                   | Shortcut                |
| :----------------------- | :---------------------- |
| **Toggle view**          | ++alt+6++ or ++ctrl+6++ |
| **Toggle Breakpoint**    | ++f2++                  |
| **Toggle Breakpoint...** | ++shift+f2++            |
| **Run to Cursor**        | ++f4++                  |
| **Watchpoint**           | ++f6++                  |
| **Memory Dump...**       | ++m++                   |
| **Step Instruction**     | ++f7++                  |
| **Step Over**            | ++f8++                  |
| **Step Out**             | ++shift+f8++            |
| **Run / Continue**       | ++f9++                  |
