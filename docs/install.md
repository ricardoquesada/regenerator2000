---
icon: material/download
description: Install Regenerator 2000 via pre-compiled binaries, Cargo, or source, and explore supported Commodore file formats and CLI options.
---

# Installation and Usage

## Installation

=== "Pre-compiled Binaries"

    Download pre-compiled binaries for **Linux**, **macOS**, and **Windows** from the [latest GitHub Release](https://github.com/ricardoquesada/regenerator2000/releases/latest) and place `regenerator2000` in your `PATH`.

=== "Crates.io (Cargo)"

    ```bash
    cargo install regenerator2000
    ```

=== "From Source"

    ```bash
    git clone https://github.com/ricardoquesada/regenerator2000.git
    cd regenerator2000
    cargo install --path .
    ```

!!! tip "Quick Start with AI Agents"

    For Antigravity or Claude Code setups, use the [regenerator2000-template](https://github.com/ricardoquesada/regenerator2000-template) repository. It includes the required agent skills and MCP permissions.

---

## Usage

Start Regenerator 2000 with an optional file path or flags:

```bash
regenerator2000 [OPTIONS] [FILE]
```

### Supported File Formats

| Format           | Behavior on Load                                                                                                                                                          |
| :--------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `.prg`           | Standard Commodore program. Parses BASIC `SYS` stubs or detects cartridge headers (`CBM80`, `A0CBM`, `CBM`, Ultimax).                                                     |
| `.crt`           | VICE cartridge image (v1/v2) for C64 (88 types), VIC-20 (11), C128 (6), and Plus/4 (5). Maps boot banks, merges 16/32 KiB banks, and accepts PRG-headed files.            |
| `.d64`           | 35/40/42-track C64 disk image. Opens a picker to choose a `.prg` from the container.                                                                                      |
| `.d71`           | 70/80-track C128/1571 double-sided disk image with a `.prg` picker.                                                                                                       |
| `.d81`           | 80-track 1581 disk image with a `.prg` picker.                                                                                                                            |
| `.t64`           | C64 tape container image with a `.prg` picker.                                                                                                                            |
| `.vsf`           | C64 VICE snapshot. Extracts 64 KB `C64MEM` RAM (plus `$8000` generic cartridge ROM if present) and sets `PC` as entry point.                                              |
| `.sid`           | HVSC Commodore 64 SID music file (`PSID`/`RSID` v1–v4, including 2SID/3SID). Loads C64 payload, annotates header metadata, labels `sid_init`/`sid_play`, and decodes RSID BASIC. |
| `.dis65`         | Imports 6502bench SourceGen project files.                                                                                                                                |
| `.bin`, `.raw`   | Raw binary without a load header. Detects cartridge headers and opens **Import Context** for System, Format, Origin, and Entry Point.                                     |
| `.regen2000proj` | Project Format v2 file storing binary, blocks, labels, comments, regions, scopes, enums, bookmarks, and settings. Writes atomically with `.v1.bak` backups on v1 upgrade. |

### Command-Line Options

#### Files & Labels

`--help`
: Print all options, file types, and your platform's configuration directory path.

`--version`
: Print the current Regenerator 2000 version.

`--import-lbl <PATH>`
: Import VICE `.lbl` symbol labels from `<PATH>`.

`--export-lbl <PATH>`
: Export symbols to a VICE `.lbl` file after loading or analysis.

#### Headless Export & Verification

`--headless`
: Run without the TUI. File input is optional with `--mcp-server` or `--mcp-server-stdio`. Any input file must end in `.regen2000proj`.

`--export-asm <PATH>`
: Export assembly source to `<PATH>`. Headless mode accepts `.regen2000proj` only.

`--export-html <PATH>`
: Export interactive HTML disassembly with clickable X-Refs to `<PATH>`.

`--assembler <NAME>`
: Override the target assembler (`64tass`, `acme`, `ca65`, or `kick`). Defaults to the saved project setting.

`--verify`
: Run roundtrip export checks across all available assemblers in `PATH` (implies `--headless`). See [Target Assemblers](assemblers.md).

#### MCP & Live Debugging

`--mcp-server`
: Start the HTTP/SSE MCP server (default port `3000`, see [MCP Integration](mcp.md)). Works with `--headless` on `.regen2000proj` files or no file.

`--mcp-port <PORT>`
: Override the HTTP/SSE MCP server port (defaults to `3000`).

`--mcp-server-stdio`
: Start the headless MCP server over stdio for subprocess clients (implies `--headless`).

`--vice <HOST:PORT>`
: Auto-connect to the VICE binary monitor at startup (e.g. `localhost:6502`). See [Live Debugger](debugger.md).

#### Dump Built-in Configs

`--dump-system-config-files <PATH>`
: Write built-in `system-*.toml` definitions to `<PATH>` and exit. See [Target Systems](systems.md#custom-systems).

`--dump-theme-files <PATH>`
: Write built-in `theme-*.toml` palettes to `<PATH>` and exit. See [Themes](themes.md#custom-themes).

`--dump-enum-files <PATH>`
: Write built-in `enum-*.toml` hardware constants to `<PATH>` and exit. See [Custom Enums](enums.md#custom-global-enums).

---

## Configuration Directory

{% include-markdown "_includes/config_dir.md" %}

---

## Recommended Terminals

!!! note

    Use a modern true-color terminal so themes, bitmap graphics protocols, and `Ctrl`/`Alt` chords render accurately.

| Platform    | Recommended Terminals                                                                    |
| :---------- | :--------------------------------------------------------------------------------------- |
| **macOS**   | [iTerm2][iterm2_url], [Ghostty][ghostty_url], [kitty][kitty_url], [WezTerm][wezterm_url] |
| **Linux**   | [Ghostty][ghostty_url], [kitty][kitty_url], [WezTerm][wezterm_url]                       |
| **Windows** | [Windows Terminal][windows_terminal_url], [WezTerm][wezterm_url]                         |

[ghostty_url]: https://ghostty.org/
[iterm2_url]: https://iterm2.com/
[kitty_url]: https://sw.kovidgoyal.net/kitty/
[wezterm_url]: https://wezterm.org/
[windows_terminal_url]: https://github.com/microsoft/terminal
