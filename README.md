# Regenerator 2000

![Rust](https://github.com/ricardoquesada/regenerator2000/actions/workflows/rust.yml/badge.svg)
[![Crates.io Version](https://img.shields.io/crates/v/regenerator2000)](https://crates.io/crates/regenerator2000)
[![discord](https://img.shields.io/discord/775177861665521725.svg)](https://discord.gg/r5aMn6Cw5q)

![logo](https://raw.githubusercontent.com/ricardoquesada/regenerator2000/main/docs/regenerator2000_logo.png)

Regenerator 2000 is an interactive 6502 disassembler for Commodore 8-bit machines. It follows the design of the original [Regenerator][regenerator].

- **⚡ Fast**: Starts immediately, scrolls large binaries smoothly, and updates control flow and cross-references in real time.
- **⏪ Non-Destructive**: Records every edit in the undo history so you can experiment with code, data, and labels safely.
- **⌨️ Keyboard-First**: Uses single-key shortcuts, arrow or Vim keys, double-click jumps, and dialog mouse controls.

You can work in two ways:

- **🕹️ Manual Analysis**: Use the terminal UI to navigate code, mark data regions, label subroutines, and add comments.
- **🤖 Automated Analysis**: Connect an AI assistant via the built-in MCP Server to classify blocks, trace routines, and name symbols.

Use either workflow on its own, or run an initial AI pass and refine the results by hand.

See the [Examples](https://retro.moe/regenerator2000/examples/) page for pre-disassembled games across Commodore platforms.

[regenerator]: https://csdb.dk/release/?id=247992

## Features

- **Disassembly**: Decodes the full 6502 instruction set and undocumented opcodes.
- **Side-by-Side Views**:
    - **Hex Dump**: Shows raw bytes with shifted/unshifted PETSCII and screencode text, synced or independent.
    - **Sprites**: Shows 64-byte chunks in single-color or multicolor mode.
    - **Bitmap**: Shows high-resolution (320x200) and multicolor (160x200) modes via Kitty, iTerm2, Sixel, or Halfblocks fallback.
    - **Charset**: Shows 8x8 character tiles in single-color or multicolor mode.
    - **Blocks**: Shows the macro layout of Code, Data, Undefined regions, Address Regions, Scopes, and Splitters.
- **Debugger**: Connects to VICE for live disassembly, breakpoints, and step controls (F2-F9) in the right pane.
- **Mini map**: Shows a mini map of the analyzed file.
- **Systems**: Supports C64, C128, VIC-20, Plus/4, C16, PET 2.0/4.0, 1541/1571/1581, and custom `system-*.toml` profiles.
- **Import**: Loads `.prg`, `.sid` (`PSID`/`RSID` v1–v4 with header metadata and `sid_init`/`sid_play` entry tracing), `.crt` (v1.0-v2.0 for C64, VIC-20, C128, and Plus/4), `.d64`, `.d71`, `.d81`, `.t64`, `.vsf`, `.dis65`, and `.regen2000proj`. Also loads raw `.bin` and `.raw` files with `CBM80`, `Ultimax`, `A0CBM`, and `CBM` header detection.
- **Binary Unpacker**: Unpacks 26 packer families and custom stubs inside a sandboxed 6502 CPU.
- **Export & Verification**: Writes `.asm` or HTML for **64tass**, **ACME**, **Kick Assembler**, and **ca65**, with in-TUI **File → Verify Export...** and CLI `--verify` byte-identical roundtrip checks.
- **Project Management**: Saves `.regen2000proj` v2 files atomically with automatic `.v1.bak` backups.
- **Analysis**: Identifies code and data regions and builds typed cross-references.
- **Editing**:
    - **Labels**: Adds, edits, and removes local and global labels.
    - **Enums**: Maps numeric literals to System, Global, and Project enum names.
    - **Comments**: Adds side comments and line comments.
    - **Origin**: Changes the load address (origin) of the binary.
    - **Address Regions**: Maps relocated overlays, gaps, auto or custom pre-labels (`f_`/`p_`/`a_`), and isolated secondary-CPU code (`Shift+R`). Pins overlay targets per site.
    - **Routine Scopes**: Creates, edits, relabels, resizes, attaches scoped zero-page variable aliases (`$FB=src_ptr`), and removes lexical subroutine scopes (`r`).
    - **BASIC Decoder**: Natively decodes tokenized Commodore BASIC (`V2.0`, `V3.5`, `V4.0`, and `V7.0`) programs (`Edit → Decode BASIC` / `r2000_decode_basic`), formatting line links, line numbers, detokenized side comments, and `SYS` entry points.
    - **Data Types**: Marks regions as Code, Byte, Word, Address, Lo/Hi or Hi/Lo tables, PETSCII, Screencode, External File, or Undefined.
    - **Undo/Redo**: Tracks up to 500 edits in the current session.
- **Navigation**: Jumps to addresses, line numbers, operand targets, cross-references, and history locations.
- **Customization**: Sets maximum x-refs, target system, target assembler, and label visibility.
- **TUI**: Provides a keyboard-driven terminal UI with Vim-style Visual Mode for batch edits.
- **MCP Server**:
    - Exposes tools over HTTP and stdio for disassembly edits, memory search, block operations, and relocated Address Regions.
    - Exposes resources for binary data and views.
    - Includes skills for block classification, relocated payload mapping, routine tracing, and symbol naming.

![hexdump screenshot](https://raw.githubusercontent.com/ricardoquesada/regenerator2000/main/docs/regenerator2000_hexdump_screenshot.png)
![charset screenshot](https://raw.githubusercontent.com/ricardoquesada/regenerator2000/main/docs/regenerator2000_charset_screenshot.png)
![sprites screenshot](https://raw.githubusercontent.com/ricardoquesada/regenerator2000/main/docs/regenerator2000_sprites_screenshot.png)
![bitmap screenshot](https://raw.githubusercontent.com/ricardoquesada/regenerator2000/main/docs/regenerator2000_bitmap_screenshot.png)
![debugger screenshot](https://raw.githubusercontent.com/ricardoquesada/regenerator2000/main/docs/regenerator2000_debugger_screenshot.png)

## Requirements

### Recommended Terminals

Use a modern terminal to ensure full support for keyboard shortcuts and rendering.

| Platform    | Recommended Terminals           |
| :---------- | :------------------------------ |
| **Windows** | Windows Terminal, WezTerm       |
| **macOS**   | iTerm2, Ghostty, kitty, WezTerm |
| **Linux**   | Ghostty, kitty, WezTerm         |

## Installation

### From Crates.io

```bash
cargo install regenerator2000
```

### From Source

```bash
git clone https://github.com/ricardoquesada/regenerator2000.git
cd regenerator2000
cargo install --path .
```

### Quick Start with AI Agents

Use the [regenerator2000-template](https://github.com/ricardoquesada/regenerator2000-template) repository to analyze binaries with Antigravity or Claude Code. It comes with the required skills and agent permissions configured.

## Usage

Start the application with an optional file path:

```bash
regenerator2000 [OPTIONS] [path/to/file.prg]
```

## CLI Options

- `--help`: Print the help message.
- `--version`: Print version information.
- `--import-lbl <PATH>`: Import VICE labels from a file.
- `--export-lbl <PATH>`: Export labels to a file after analysis or import.
- `--export-asm <PATH>`: Export assembly code to a file after analysis or import.
- `--export-html <PATH>`: Export HTML to a file after analysis or import.
- `--assembler <NAME>`: Override the assembler format for export (`64tass`, `acme`, `ca65`, or `kick`).
- `--headless`: Run without the TUI for batch processing. Any input file must be `.regen2000proj`.
- `--verify`: Verify byte-identical export across available assemblers in `PATH`. Implies `--headless`.
- `--mcp-server`: Run the HTTP MCP server (default port `3000`). Works with `--headless`.
- `--mcp-port <PORT>`: Set the port for the HTTP MCP server (defaults to `3000`).
- `--mcp-server-stdio`: Run the stdio MCP server. Implies `--headless`.
- `--vice <HOST:PORT>`: Connect to the VICE binary monitor at startup (for example, `--vice localhost:6502`).
- `--dump-system-config-files <PATH>`: Write all built-in system config files (`system-*.toml`) to a directory and exit.
- `--dump-theme-files <PATH>`: Write all built-in theme files (`theme-*.toml`) to a directory and exit. Place modified files in the [config directory](https://retro.moe/regenerator2000/themes/#custom-themes) to add custom themes.
- `--dump-enum-files <PATH>`: Write all built-in enum files (`enum-*.toml`) to a directory and exit. Place modified files in the [config directory](https://retro.moe/regenerator2000/enums/#custom-global-enums) to add custom enums.

Supported file formats: `.prg`, `.sid`, `.crt`, `.d64`, `.d71`, `.d81`, `.t64`, `.vsf`, 6502bench (`.dis65`), `.bin`, `.raw`, and `.regen2000proj`.

## Keyboard Shortcuts

See the [Keyboard Shortcuts](https://retro.moe/regenerator2000/keyboard_shortcuts/) page for the complete list of shortcuts.

## Support and Documentation

- [Documentation](https://retro.moe/regenerator2000/)
- [Examples](https://retro.moe/regenerator2000/examples/): View disassembled Commodore games and software across supported platforms.
- [Support in Discord][discord]: Join the `#regenerator2000` channel under **"Misc Projects"**.

[discord]: https://discord.gg/r5aMn6Cw5q

## Contributing

Submit a Pull Request to contribute changes.

## Acknowledgements

- [Regenerator][regenerator]: The original 6502 disassembler for Windows.
- [unp64][unp64]: The C64 binary unpacker by iAN CooG that forms the basis of the `regenerator2000-unpacker` crate.
- [64tass][64tass], [ACME][ACME], [Kick Assembler][Kick Assembler], [ca65][ca65]: Supported assemblers.

[unp64]: https://csdb.dk/release/?id=260619
[64tass]: https://tass64.sourceforge.net/
[ACME]: https://sourceforge.net/projects/acme-crossass/
[Kick Assembler]: http://www.theweb.dk/KickAssembler/
[ca65]: https://cc65.github.io/

## License

Dual license: MIT and Apache 2.
