---
theme:
  name: catppuccin-mocha
  override:
    footer:
      style: template
      left: "Regenerator 2000 — Transmission64 2026"
      center: "github.com/ricardoquesada/regenerator2000"
      right: "{current_slide} / {total_slides}"
options:
  implicit_slide_ends: true
  end_slide_shorthand: true
  image_attributes_prefix: "image:"
---

<!-- no_footer -->
<!-- alignment: center -->
<!-- new_lines: 2 -->

![image:width:45%](../regenerator2000_logo.png)

<!-- new_lines: 1 -->

**Blazing-Fast, Keyboard-First 6502 Disassembler for Commodore 8-Bit Machines**

Ricardo Quesada — Transmission64 2026

<!-- speaker_note:
Welcome everyone! Today I'm excited to show you Regenerator 2000 — a blazing-fast, keyboard-first 6502 disassembler built for Commodore 8-bit machines.
-->

---

# What Is Regenerator 2000?

<!-- column_layout: [1, 1] -->

<!-- column: 0 -->
### Heritage & Philosophy
- Inspired by Tom-Cat / Nostalgia's classic **Regenerator**
- **Goal**: Turn raw binaries into **clean, documented, byte-exact source** — fast & non-destructively
- **Opinionated**: Built first for my own reverse-engineering needs and workflow
- **Old-school look, modern features**: Intentional retro TUI (**macOS, Linux, Windows**) with modern tooling under the hood

<!-- column: 1 -->
### 6502 & Commodore Support
- **CPU**: Full **MOS 6502** + **undocumented opcodes** (`lax`, `sax`, `dcp`, `isc`, `slo`, `rla`...)
- **Computers**: C64, C128, VIC-20, Plus/4, C16, PET (2.0/4.0)
- **Drives**: 1541, 1571, 1581
- **Formats**: `.prg`, `.d64`/`.d71`/`.d81`, `.t64`, `.crt`, `.vsf` (VICE), `.dis65` (6502bench), `.raw`

<!-- reset_layout -->

<!-- speaker_note:
Regenerator 2000 is inspired by Tom-Cat's classic Regenerator, with a clear goal: turn raw 8-bit binaries back into clean, documented, byte-exact source code—fast and non-destructively.
I built it first and foremost for my own needs, so it's deliberately opinionated about workflow.
And yes—it looks old-school on purpose! I love classic terminal UIs on macOS, Linux, and Windows, even though under the hood it packs modern features like a built-in 6502 unpacker, live VICE debugging, byte-exact assembler verification, and headless scripting.
Before we start the live demo, I want to share *why* I love disassembling old games.
-->

---

# Why Disassemble Old Games? Digital Archaeology

<!-- column_layout: [4, 5] -->

<!-- column: 0 -->
### 🏺 The Archaeological Spirit
- **Started Modding *Commando***
  - Began disassembling *Commando* just to make some changes, spotted **unused sprites and sound effects**, and decided to do a **full disassembly** to see what else I could learn
- **How '80s Games Were Built**
  - Fascinating window into how games were actually developed, debugged, and shipped in the 1980s
- **Cut Content & Easter Eggs**
  - Uncover unfinished features, left-behind debug tools, and possible hidden Easter eggs

<!-- column: 1 -->
### 🔍 Field Notes from the Bytes
- ***Commando* (C64, 1985)**
  - Found an **unfinished 4th level** (plus unused sprites & SFX) — *were they short on time?*
- ***Rambo: First Blood Part II* (C64, 1985)**
  - Uncovered **Martin Galway's test music routine** still inside the game!
- ***Burnin' Rubber* (C64, 1983)**
  - Heavy **spaghetti code** (`JMP`-split routines, 3-byte ZP ops, `.T0400,07FF,2C00` in RAM) — *coded directly in a **monitor** instead of an assembler?*

<!-- reset_layout -->

<!-- speaker_note:
Why do I spend nights disassembling 40-year-old Commodore games? To me, it's digital archaeology—it's fascinating to learn how games were actually developed back in the '80s.
It started when I began disassembling Commando just to make some changes. I spotted unused sprites and sound effects, and decided to do a full disassembly to see what else I could learn—uncovering an unfinished 4th level too, probably cut when they ran short on time before the deadline.
Doing a full debug and disassembly like that lets you uncover cut features, clues on how developers built the game, and possible hidden Easter eggs nobody expected players to find.
In Rambo, I found Martin Galway's hidden music test routine still inside the game.
In Burnin' Rubber, the code uses a tangled layout. Routines jump across RAM, NOPs hide debug JSRs, and 3-byte loads hit zero page. A literal '.T0400,07FF,2C00' command sits in RAM because the developer coded live in a machine-code monitor instead of an assembler!
-->

---

# Core Pillars: Fast, Non-Destructive & Keyboard-First

<!-- column_layout: [1, 1] -->

<!-- column: 0 -->
### ⚡ Fast & Non-Destructive
- **Instant Startup (`< 10 ms`)**
  - Native binary with minimal memory footprint — opens 64 KB projects immediately
- **Zero-Latency Navigation**
  - Smooth 60+ fps scrolling through full 64 KB programs
- **Instant Flow & X-Ref Re-Analysis**
  - Real-time typed cross-references (`Call`, `Jump`, `Read`, `Write`, `RMW`)
- **Non-Destructive Editing**
  - Nothing is destructive — **every action** can be undone/redone (`u` / `Ctrl+R`)

<!-- column: 1 -->
### ⌨️ Keyboard-First (Mouse-Friendly)
- **Single-Key Mnemonics**
  - Designed for uninterrupted reverse-engineering flow state
- **Standard & Vim-Style Navigation**
  - Normal cursor keys (`↑`/`↓`, `PgUp`/`PgDn`) + `Shift+↑`/`↓` to select
  - Vim-style `j`/`k` movement, `/` search, and `Shift+V` visual selection
- **Instant Control-Flow Surfing**
  - `Enter` jumps into any target/pointer; `Backspace` pops back
- **Pragmatic Mouse Support**
  - Click the **Minimap bar** to teleport, scroll wheels, drag selections, and click menus (`F10`)

<!-- reset_layout -->

<!-- speaker_note:
Three things define the daily experience in Regenerator 2000:
First, it is *fast*: it launches instantaneously, and every time you reclassify a block or table, cross-references and flow arrows recompute in microseconds.
Second, *nothing is destructive*: every single action—converting code to bytes, splitting tables, renaming labels—can be undone with 'u' and redone with Ctrl+R, so you can experiment fearlessly without ever worrying about messing up your disassembly.
Third, it is unapologetically keyboard-driven, while keeping pragmatic mouse support right out of the box.
-->

---

# The Single-Key Disassembly Workflow

<!-- column_layout: [5, 4] -->

<!-- column: 0 -->
| Key              | Action                                          |
| :--------------- | :---------------------------------------------- |
| `c` / `d`        | Convert to **Code** / **Disassemble** flow      |
| `b` / `w` / `a`  | **Byte** / **Word** / **Address** (pointer)     |
| `p` / `s`        | **PETSCII** / **Screencode** text               |
| `<` / `>`        | **Lo/Hi** or **Hi/Lo** split address tables     |
| `[` / `]`        | Link `#<label` / `#>label` immediate pairs      |
| `l`              | Set / rename **Label** (`s_`, `j_`, `b_`, `p_`) |
| `;` / `:`        | Add **Side Comment** / **Line Comment**         |
| `i` / `e`        | Cycle **Hex/Dec/Bin** / Apply **Enum**          |
| `r` / `\|`       | Lexical **Scope** / Toggle **Splitter**         |
| `Enter` / `Bksp` | **Follow** operand / **Jump back** in history   |
| `u` / `Ctrl+R`   | **Undo** / **Redo** any action                  |

<!-- column: 1 -->
```ca65
; Before: raw unanalyzed bytes
.C000  A9 00     lda #$00
.C002  8D 20 D0  sta $d020
.C005  A2 14     ldx #$14
.C007  BD 10 C0  lda $c010,x

; After pressing: l, ;, <, [ and ]
init_irq:
    lda #<raster_irq    ; [ links Lo byte
    sta $0314           ; Hardware IRQ Lo
    lda #>raster_irq    ; ] links Hi byte
    sta $0315           ; Hardware IRQ Hi
    rts

; < formats split Lo/Hi jump tables:
irq_table_lo:
    .byte <stage_top, <stage_mid, <stage_bot
irq_table_hi:
    .byte >stage_top, >stage_mid, >stage_bot
```

<!-- reset_layout -->

<!-- speaker_note:
Here is why keyboard shortcuts make such a big difference on 6502 code.
6502 demos and games constantly use split Lo/Hi address tables and immediate #< and #> pointer loads because the CPU only has 8-bit index registers.
In Regenerator 2000, you highlight a split table, press '<', and it automatically pairs the low and high byte rows into symbolic label references. Press '[' and ']' on immediate loads, and it links them directly to the target subroutine.
-->

---

# 1. Synchronized Views: Sprites & Charset

Inspect code alongside live-decoded sprites and character sets (`Alt+1` .. `Alt+5`, `Tab` to focus, `Enter` to sync):

<!-- column_layout: [1, 1] -->

<!-- column: 0 -->
![Sprites View](../regenerator2000_sprites_screenshot.png)

- **Sprites (`Alt+3`)**: 24×21 hi-res & multicolor (`m`), 2- or 1-column layout
- **Instant Sync**: Press `Enter` on any sprite to jump disassembly straight to its address

<!-- column: 1 -->
![Charset View](../regenerator2000_charset_screenshot.png)

- **Charset (`Alt+4`)**: 8×8 hi-res & multicolor (`m`) fonts and level tiles (`8`- or `4`-char grid)
- **Blocks (`Alt+1`)**: Structural map of **Code**, **Data**, and **Scopes**

<!-- reset_layout -->

<!-- speaker_note:
Software archaeology isn't just about instructions—it's about spotting where the sprites, charsets, bitmaps, and data tables hide in memory.
With Alt+1 through Alt+5, you open synchronized side-by-side views right next to your disassembly.
Here you can see Sprites (`Alt+3`) and Charset (`Alt+4`) in single-color or multicolor mode—ideal for spotting unused enemy sprites, custom 8x8 fonts, and level tile sets. Spot an asset, press Enter, and your disassembly cursor jumps straight to that address.
-->

---

# 1. Synchronized Views: Bitmap & Hex View

Render full-screen bitmaps and inspect raw memory tables & strings right next to your code:

<!-- column_layout: [1, 1] -->

<!-- column: 0 -->
![Bitmap View](../regenerator2000_bitmap_screenshot.png)

- **Bitmap (`Alt+5`)**: Full 320×200 hi-res & 160×200 multicolor (`m`) inside the terminal
- **Screen RAM Overlay**: Cycle color RAM (`s`) or pair `+8000` bytes (`x`)

<!-- column: 1 -->
![Hex View](../regenerator2000_hexdump_screenshot.png)

- **Hex View (`Alt+2`)**: Value-colored bytes (`16`- or `8`-byte rows) highlight tables & padding
- **Live Text Decoding**: Press `m` to cycle **PETSCII** and **Screencode** (shifted / unshifted)

<!-- reset_layout -->

<!-- speaker_note:
The same synchronized workflow extends to full-screen graphics and raw memory.
Alt+5 opens the Bitmap view, rendering full 320x200 hi-res or 160x200 multicolor bitmaps with Screen RAM overlay right inside the terminal.
Alt+2 opens the Hex View, where color-coded bytes highlight lookup tables, zero-padding, and leftover monitor artifacts, while pressing 'm' cycles live between PETSCII and Screencode text.
-->

---

# 2. Live VICE Debugger Integration

Connect directly to **VICE** (`x64sc -binarymonitor` + `--vice localhost:6502` or `Alt+6`):

<!-- column_layout: [4, 5] -->

<!-- column: 0 -->
### Live Machine State in Your Disassembler
- **CPU & Stack**: `A`, `X`, `Y`, `SP`, `P` flags, and top of stack
- **Hardware Registers**:
  - **C64/C128**: VIC-II, CIA 1 & 2, `$00`/`$01` PLA port
  - **VIC-20 / Plus/4**: VIC-I / TED registers
  - **Vectors**: `$FFFA` (NMI), `$FFFC` (RESET), `$FFFE` (IRQ)
- **Delta Highlighting**: Modified registers & bytes light up on every step
- **Controls**:
  - `F2` Breakpoint | `F6` Watchpoint | `m` Live RAM Dump
  - `F4` Run to Cursor | `F7` Step In | `F8` Step Over | `F9` Run

<!-- column: 1 -->
![Debugger View](../regenerator2000_debugger_screenshot.png)

<!-- reset_layout -->

<!-- speaker_note:
Static analysis takes you far, but when a demo banks out KERNAL via $01, chains raster IRQs, or runs self-modifying speedcode, you want a live debugger.
Regenerator 2000 speaks VICE's native binary monitor protocol. You can set breakpoints with F2, watchpoints with F6, step with F7/F8, and watch VIC-II registers, CIA timers, $01 banking, and hardware IRQ vectors change in real time right alongside your commented disassembly.
-->

---

# 3. Multi-Assembler Export & Roundtrip Verification

Turn any binary back into **100% re-assemblable source code** (`Ctrl+E` or `--export-asm`):

<!-- column_layout: [1, 1] -->

<!-- column: 0 -->
### 4 First-Class Assembler Backends
- **64tass** (`--assembler 64tass`)
- **ACME** (`--assembler acme`)
- **KickAssembler** (`--assembler kick`)
- **ca65** (`--assembler ca65`)
- Plus standalone **HTML** export (`--export-html`) and **VICE Labels** (`--import-lbl` / `--export-lbl`)

<!-- column: 1 -->
### Zero-Trust Roundtrip (`--verify`)
```bash
$ regenerator2000 --verify intro.regen2000proj
```
1. Exports the project to `.asm` for each assembler
2. Runs the real assembler (`64tass`, `acme`, `kickass`, `cl65`)
3. Compares the output **byte-for-byte** against the original binary!

<!-- reset_layout -->

> **Why this matters**: You never have to guess if a label offset, undocumented opcode, or split table broke your build. If `--verify` passes, your exported `.asm` produces the exact same bytes.

<!-- speaker_note:
The ultimate test of a disassembler is: can I assemble the exported source file and get the exact same binary back byte-for-byte?
Regenerator 2000 supports the big four assemblers: 64tass, ACME, KickAssembler, and ca65.
Even better, pass the --verify flag and Regenerator 2000 will export your project, invoke the actual assemblers behind the scenes, and diff the generated binary against the original. Once it's green, you can immediately start modifying effects or porting the code.
-->

---

# 4. Built-in 6502 Emulation Unpacker

Most C64 games, demos, and intros are crunched — Regenerator 2000 unpacks them **automatically on load**:

```
┌───────────────────┐      ┌─────────────────────────┐      ┌────────────────────────────┐
│   Packed Binary   │ ───▶ │   Run in 6502 Sandbox   │ ───▶ │   Unpacked @ Entry Point   │
└───────────────────┘      └─────────────────────────┘      └────────────────────────────┘
```

- **Inspired by iAN CooG's `unp64`**: Built-in 6502 sandbox — no need to run `unp64` externally and load its output
- **26 Packers Detected Out of the Box** *(+ generic RAM-write fallback for custom crunchers)*:
  - *Exomizer, Dali, ByteBoozer, TSCrunch, PuCrunch, Cruel Cruncher, Time Cruncher, Action Replay, Final Cartridge III, ALZ64, TinyCrunch, ECA...*
- **Ready to Disassemble**: Strips the depacker stub and drops your cursor right at the real entry point

<!-- speaker_note:
If you grab a C64 game, demo, or intro, 9 times out of 10 it's packed with Exomizer, Dali, ByteBoozer, TSCrunch, or an old-school cruncher.
Instead of running iAN CooG's unp64 from the command line first and then loading its unpacked output file, Regenerator 2000 has a built-in 6502 sandbox inspired by unp64 so you skip that extra step completely.
When you open a packed binary, it detects the cruncher, emulates the decruncher in milliseconds while tracking every RAM write, strips away the depacker workspace, and drops you right at the unpacked entry point.
-->

---

# Scripting, Headless CLI & Optional MCP Server

Built as a modular library (`regenerator2000-core`) + TUI (`regenerator2000-tui`):

<!-- column_layout: [1, 1] -->

<!-- column: 0 -->
### 🛠️ Headless CLI & Makefiles
Automate exports, label sync, and verification in your build scripts:
```bash
# Headless export to 64tass + VICE labels
regenerator2000 --headless \
  --assembler 64tass \
  --export-asm build/demo.asm \
  --export-lbl build/demo.lbl \
  project.regen2000proj
```

<!-- column: 1 -->
### 🔌 Local MCP Server (Optional)
Programmatic RPC access (`--mcp-server` / `--mcp-server-stdio`):
- Exposes disassembly, search, X-Ref, and block operations over a local socket
- Useful for custom scripts or **optional** AI-assisted chores (e.g., auto-commenting KERNAL calls or BASIC stubs)
- **100% Optional**: You stay in full control of the craft

<!-- reset_layout -->

<!-- speaker_note:
Finally, under the hood, all analysis and state logic lives in a clean core crate.
That means you can run Regenerator 2000 completely headlessly from a Makefile or script to export .asm and VICE label files.
It also includes an optional MCP server interface—so if you ever want to script bulk operations or offload repetitive chores like labeling standard KERNAL routines, the hooks are there, while keeping manual reverse-engineering front and center.
-->

---

# Live Demo Time! 🕹️

Let's take a real Commodore binary from raw bytes to clean, re-assemblable source:

1. **Load & Auto-Unpack** — Open a crunched binary / disk image and inspect the **Minimap** & **Blocks View** (`Alt+1`)
2. **Asset Hunting** — Find hidden **Sprites** (`Alt+3`), **Charsets** (`Alt+4`), **Bitmaps** (`Alt+5`), and **PETSCII/Screencodes** (`Alt+2`)
3. **Keyboard-First Disassembly** — Follow control flow (`Enter` / `Backspace`), format code/data (`c`, `b`, `w`, `p`, `s`), link split Lo/Hi tables (`<`, `>`, `[`, `]`), and label routines (`l`, `;`)
4. **Live VICE Debugging** — Connect to `x64sc -binarymonitor` (`Alt+6`), hit a raster IRQ breakpoint (`F2`), and inspect VIC-II / `$01` registers live
5. **Export & Verify** — Export to **64tass / KickAssembler** (`Ctrl+E`) and run `--verify` for a byte-identical rebuild!

<!-- alignment: center -->

**`cargo install regenerator2000`**
`https://github.com/ricardoquesada/regenerator2000`

<!-- speaker_note:
Enough slides—let's see it in action!
In the terminal next door, we're going to load a binary, unpack it, hunt down its graphics assets using the side-by-side views, dissect its IRQ routines with single-key shortcuts, hook up live VICE debugging, and export a byte-exact assembly file. Let's switch to the terminal!
-->
