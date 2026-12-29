---
icon: material/keyboard-outline
description: Complete keyboard shortcut reference for Regenerator 2000 organized by pane, editing action, navigation, search, debugger, and menus.
---

# Keyboard Shortcuts

Regenerator 2000 is keyboard-first. Single keys and chords drive edits and jumps, while mouse clicks and drags select or scroll.

- **Block types:** Single letters or `Shift` + letter convert blocks (such as ++c++ for Code or ++b++ for Byte).
- **Dialogs & global actions:** `Ctrl` or `Alt` chords open dialogs and run commands. Every `Ctrl` chord that collides with terminals or `tmux` (like ++ctrl+2++) has an `Alt` equivalent (++alt+2++).

---

## General & File Operations

| Action                                       | Shortcut                      |
| :------------------------------------------- | :---------------------------- |
| **Activate Main Menu**                       | ++f10++                       |
| **Quit**                                     | ++ctrl+q++                    |
| **Open File**                                | ++ctrl+o++                    |
| **Open Recent Projects**                     | ++alt+o++ or ++ctrl+shift+o++ |
| **Save Project**                             | ++ctrl+s++                    |
| **Save Project As**                          | ++alt+s++ or ++ctrl+shift+s++ |
| **Export to .asm**                           | ++ctrl+e++                    |
| **Export to .asm as...**                     | ++alt+e++ or ++ctrl+shift+e++ |
| **Import / Export VICE Labels**              | _(menu only)_                 |
| **Document Settings**                        | ++alt+d++ or ++ctrl+shift+d++ |
| **Settings**                                 | ++alt+p++ or ++ctrl+comma++   |
| **Undo**                                     | ++u++                         |
| **Redo**                                     | ++ctrl+r++                    |
| **Switch Pane** _(Disassembly ↔ right pane)_ | ++tab++                       |

---

## Companion Views

| Action                                             | Shortcut                |
| :------------------------------------------------- | :---------------------- |
| **Toggle Blocks View**                             | ++alt+1++ or ++ctrl+1++ |
| **Cycle Hex Dump View** _(16 cols → 8 cols → Off)_ | ++alt+2++ or ++ctrl+2++ |
| **Cycle Sprites View** _(2 cols → 1 col → Off)_    | ++alt+3++ or ++ctrl+3++ |
| **Cycle Charset View** _(8 cols → 4 cols → Off)_   | ++alt+4++ or ++ctrl+4++ |
| **Toggle Bitmap View**                             | ++alt+5++ or ++ctrl+5++ |
| **Toggle Debugger Panel**                          | ++alt+6++ or ++ctrl+6++ |

---

## Disassembly — Editing

| Action                                                | Shortcut                                      |
| :---------------------------------------------------- | :-------------------------------------------- |
| **Disassemble Address (flow analysis)**               | ++d++                                         |
| **Convert to Code**                                   | ++c++                                         |
| **Convert to Byte**                                   | ++b++                                         |
| **Convert to Word**                                   | ++w++                                         |
| **Convert to Address**                                | ++a++                                         |
| **Convert to PETSCII Text**                           | ++p++                                         |
| **Convert to Screencode Text**                        | ++s++                                         |
| **Convert to External File**                          | ++shift+e++                                   |
| **Convert to Undefined**                              | ++question-mark++                             |
| **Set Lo/Hi Address Table**                           | ++less-than++                                 |
| **Set Hi/Lo Address Table**                           | ++greater-than++                              |
| **Set Lo/Hi Word Table**                              | ++comma++                                     |
| **Set Hi/Lo Word Table**                              | ++period++                                    |
| **Pack Lo/Hi Address (Immediate Mode)**               | ++open-bracket++                              |
| **Pack Hi/Lo Address (Immediate Mode)**               | ++close-bracket++                             |
| **Next/Prev Immediate Mode Format** _(Hex, Dec, Bin)_ | ++i++ / ++shift+i++                           |
| **Apply Enum** _(Immediate, Byte, Word)_              | ++e++                                         |
| **Manage Enums...**                                   | _(menu only)_                                 |
| **Set Label**                                         | ++l++                                         |
| **Set Symbolic Offset**                               | ++o++                                         |
| **Increment/Decrement Symbolic Offset**               | ++plus++ / ++minus++ (or `=`)                 |
| **Add Side Comment**                                  | ++semicolon++                                 |
| **Add Line Comment**                                  | ++colon++                                     |
| **Routine (Scope)**                                   | ++r++                                         |
| **Relocate (Pseudo-PC)**                              | ++shift+r++                                   |
| **Nudge Scope Boundary**                              | ++alt+up++ / ++alt+down++                     |
| **Remove Scope / Exclude External Address**           | ++delete++                                    |
| **Toggle Splitter**                                   | ++pipe++                                      |
| **Toggle Collapsed Block**                            | ++ctrl+k++                                    |
| **Toggle Bookmark**                                   | ++ctrl+b++                                    |
| **List Bookmarks**                                    | ++ctrl+shift+b++ or ++alt+b++ (`Alt+Shift+B`) |
| **Analyze**                                           | ++ctrl+a++                                    |

---

## Disassembly — Navigation

| Action                                                  | Shortcut                                               |
| :------------------------------------------------------ | :----------------------------------------------------- |
| **Move Cursor**                                         | ++up++ / ++down++ / ++j++ / ++k++                      |
| **Page Up/Down**                                        | ++page-up++ / ++page-down++ or ++ctrl+u++ / ++ctrl+d++ |
| **Home/End**                                            | ++home++ / ++end++                                     |
| **Jump to Address**                                     | ++ctrl+g++ or ++alt+g++                                |
| **Jump to Line**                                        | ++ctrl+shift+g++ or ++alt+shift+g++                    |
| **Jump to Line / End of File**                          | number + ++shift+g++                                   |
| **Jump to Operand** _(1 target jumps, 2+ opens picker)_ | ++enter++                                              |
| **Jump Back (History)**                                 | ++backspace++                                          |
| **Next Unexplored Block**                               | ++ctrl+n++ or ++alt+n++                                |
| **Prev Unexplored Block**                               | ++ctrl+shift+n++ or ++alt+shift+n++                    |

---

## Companion View Controls

### Hexdump

| Action                                                                     | Shortcut                                                         |
| :------------------------------------------------------------------------- | :--------------------------------------------------------------- |
| **Column Navigation**                                                      | ++left++ / ++right++ / ++h++ / ++l++                             |
| **Toggle Visual Mode**                                                     | ++shift+v++                                                      |
| **Select Bytes**                                                           | ++shift+up++ / ++shift+down++ / ++shift+left++ / ++shift+right++ |
| **Clear Selection**                                                        | ++escape++                                                       |
| **Convert to Byte**                                                        | ++b++                                                            |
| **Next / Prev Hex Text Mode** _(Screencode / PETSCII shifted & unshifted)_ | ++m++ / ++shift+m++                                              |
| **Jump to Disassembly + update cursor**                                    | ++enter++                                                        |

### Sprites

| Action                                  | Shortcut                                                         |
| :-------------------------------------- | :--------------------------------------------------------------- |
| **Column Navigation** _(2-sprites)_     | ++left++ / ++right++ / ++h++ / ++l++                             |
| **Toggle Visual Mode**                  | ++shift+v++                                                      |
| **Select Sprites**                      | ++shift+up++ / ++shift+down++ / ++shift+left++ / ++shift+right++ |
| **Clear Selection**                     | ++escape++                                                       |
| **Convert to Byte**                     | ++b++                                                            |
| **Toggle Multicolor Sprites**           | ++m++                                                            |
| **Jump to Disassembly + update cursor** | ++enter++                                                        |

### Charset

| Action                                  | Shortcut                                                         |
| :-------------------------------------- | :--------------------------------------------------------------- |
| **Column Navigation**                   | ++left++ / ++right++ / ++h++ / ++l++                             |
| **Toggle Visual Mode**                  | ++shift+v++                                                      |
| **Select Characters**                   | ++shift+up++ / ++shift+down++ / ++shift+left++ / ++shift+right++ |
| **Clear Selection**                     | ++escape++                                                       |
| **Convert to Byte**                     | ++b++                                                            |
| **Toggle Multicolor Charset**           | ++m++                                                            |
| **Jump to Disassembly + update cursor** | ++enter++                                                        |

### Bitmap

| Action                                             | Shortcut                      |
| :------------------------------------------------- | :---------------------------- |
| **Toggle Visual Mode**                             | ++shift+v++                   |
| **Select Bitmaps**                                 | ++shift+up++ / ++shift+down++ |
| **Clear Selection**                                | ++escape++                    |
| **Convert to Byte**                                | ++b++                         |
| **Toggle Multicolor Bitmap**                       | ++m++                         |
| **Next / Prev Screen RAM** _(0x0000, 0x0400, ...)_ | ++s++ / ++shift+s++           |
| **Screen RAM after Bitmap**                        | ++x++                         |
| **Jump to Disassembly + update cursor**            | ++enter++                     |

### Blocks

| Action                                  | Shortcut   |
| :-------------------------------------- | :--------- |
| **Toggle Collapsed Block**              | ++ctrl+k++ |
| **Jump to Disassembly + update cursor** | ++enter++  |

---

## Live Debugger (VICE)

| Action                   | Shortcut     |
| :----------------------- | :----------- |
| **Toggle Breakpoint**    | ++f2++       |
| **Toggle Breakpoint...** | ++shift+f2++ |
| **Watchpoint**           | ++f6++       |
| **Memory Dump...**       | ++m++        |
| **Run to Cursor**        | ++f4++       |
| **Step Instruction**     | ++f7++       |
| **Step Over**            | ++f8++       |
| **Step Out**             | ++shift+f8++ |
| **Continue**             | ++f9++       |

---

## Search & Selection

| Action                     | Shortcut                                                    |
| :------------------------- | :---------------------------------------------------------- |
| **Vim Search**             | ++slash++                                                   |
| **Next / Previous Match**  | ++n++ / ++shift+n++                                         |
| **Search Dialog**          | ++ctrl+f++                                                  |
| **Find Next / Previous**   | ++f3++ / ++shift+f3++                                       |
| **Go to symbol**           | ++ctrl+p++                                                  |
| **Go to Cross References** | ++ctrl+x++                                                  |
| **Toggle Visual Mode**     | ++shift+v++                                                 |
| **Select Text**            | ++shift+up++ / ++shift+down++ / Visual Mode + ++j++ / ++k++ |
| **Clear Selection**        | ++escape++                                                  |
| **Drag to Select**         | Mouse Drag                                                  |
| **Double-Click Line**      | Jump to Operand / Toggle Collapsed Block                    |

---

## Menus

| Action                   | Shortcut                                                                                                      |
| :----------------------- | :------------------------------------------------------------------------------------------------------------ |
| **Navigate Menu**        | ++arrow-up++, ++arrow-down++, ++arrow-left++, ++arrow-right++ or ++j++ / ++k++ / ++h++ / ++l++, Mouse Scroll  |
| **First / Last / Page**  | ++home++, ++end++, ++page-up++, ++page-down++                                                                 |
| **Select Item**          | ++enter++ or Left-Click                                                                                       |
| **Close Menu**           | ++escape++ or Left-Click Outside                                                                              |
| **File Menu**     | ++alt+f++                                                     |
| **Edit Menu**     | ++alt+t++                                                     |
| **Jump Menu**     | ++alt+j++                                                     |
| **Search Menu**   | ++alt+r++                                                     |
| **View Menu**     | ++alt+v++                                                     |
| **Debugger Menu** | ++alt+u++                                                     |
| **Help Menu**     | ++alt+h++                                                     |

---

## Jump to Operand Picker

Press ++enter++ on an **Address**, **Lo/Hi Address**, or **Hi/Lo Address** line with two or more unique targets to open **Jump to Operand**. Single-target lines jump immediately. See [Views — Jump to Operand](views.md#jump-to-operand) for details.

| Action                       | Control                                                |
| :--------------------------- | :----------------------------------------------------- |
| **Move Selection**           | ++up++ / ++down++ / ++j++ / ++k++, or Mouse Scroll     |
| **Page Up / Page Down**      | ++page-up++ / ++page-down++                            |
| **First / Last Target**      | ++home++ / ++end++                                     |
| **Quick Jump (Targets 1–9)** | `1`–`9`                                                |
| **Jump to Selected Target**  | ++enter++ or Left-Click Row                            |
| **Cancel / Close**           | ++escape++, `[x]` Button, or Left-Click Outside Dialog |

---

## Dialog & Inline Search Controls

| Surface                        | Controls                                                                                                                                                                                                                  |
| :----------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Inline `/` Search**          | `Ctrl+U` clear query · `Ctrl+W` delete previous word · `Up` recall previous query · `Backspace` on empty query cancels                                                                                                    |
| **Search Dialog (`Ctrl+F`)**   | `Enter` search next · `Shift+Enter` search previous · `Tab` / `Shift+Tab` switch focus · `Alt+L`/`C`/`I`/`H`/`T`/`R`/`A`/`N` toggle filters · `h`/`j`/`k`/`l` + `Space` in filters · Mouse click / outside-click close    |
| **Go to Symbol (`Ctrl+P`)**    | Filter by label name or hex address (`$1000`, `0x1000`) · `Ctrl+U` clear · `Ctrl+W` delete word · `Ctrl+N`/`Ctrl+P`, `Up`/`Down`, `PageUp`/`PageDown`, `Home`/`End` · Mouse scroll / click / double-click / outside-click |
| **Find References (`Ctrl+X`)** | `Tab`/`Shift+Tab` or `a`/`r`/`w`/`c`/`J`/`o` filter by kind (`All`, `Read`, `Write`, `Call`, `Jump`, `Offset`) · `j`/`k`, `Home`/`End`, `PageUp`/`PageDown` · Mouse scroll / click / double-click / outside-click         |
| **Open Recent (`Alt+O`)**      | `1`–`9` quick-open · `Delete`/`Backspace` remove entry · `j`/`k`, `Home`/`End`, `PageUp`/`PageDown` · Mouse scroll / click / outside-click                                                                                |
| **Modal Lists & Settings**     | `j`/`k`/`h`/`l`, `Home`/`End`, `PageUp`/`PageDown`, `Ctrl+U` clear inputs, scroll wheel, row clicks, and outside-click close (`Backspace` goes to parent folder in File Browser)                                          |
