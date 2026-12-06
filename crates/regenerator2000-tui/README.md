# regenerator2000-tui

Terminal User Interface (TUI) crate for [Regenerator 2000](https://github.com/ricardoquesada/regenerator2000), built with [ratatui](https://ratatui.rs/) and crossterm.

## Overview

- **`ui`** — Disassembly, Hex Dump, Sprites, Charset, Bitmap, Blocks, and Live Debugger views, plus modal dialogs and menu bar.
- **`events`** — Event loop coordinating terminal input, MCP server requests, VICE monitor updates, and background unpacking.
- **`terminal_graphics`** — Terminal graphics probing and rendering for Kitty, iTerm2, Sixel, and Halfblocks fallback.
- **`theme` / `theme_file`** — Built-in and custom TOML color palettes.
- **`ui_state`** — Transient UI state wrapping `regenerator2000_core::view_state::CoreViewState`.

## Documentation

- [User Guide & Reference](https://retro.moe/regenerator2000/)
- [Keyboard Shortcuts](https://retro.moe/regenerator2000/keyboard_shortcuts/)

## License

Dual-licensed under MIT and Apache 2.0.
