# regenerator2000-core

UI-agnostic reverse-engineering engine for [Regenerator 2000](https://github.com/ricardoquesada/regenerator2000), an interactive 6502 disassembler focused on Commodore 8-bit machines.

## Modules

- **`state`** — Persistent project state (`AppState`), `AnnotationManager`, address regions, scopes, enums, and `.regen2000proj` serialization.
- **`disassembler`** — 6502 decoding and formatter backends for 64tass, ACME, KickAssembler, and ca65.
- **`analyzer`** — Recursive control-flow analyzer, auto-labeling, and typed cross-references (`XRef`).
- **`commands`** — Undoable `Command` system and `UndoStack`.
- **`parser`** — Importers for `.prg`, `.crt`, `.d64`/`.d71`/`.d81`, `.t64`, `.vsf`, `.dis65`, and VICE `.lbl` files.
- **`exporter`** — Assembly and interactive HTML exporters with roundtrip verification.
- **`vice`** — VICE binary monitor client for live debugging.
- **`mcp`** *(optional `mcp` feature)* — Model Context Protocol (MCP) server over HTTP/SSE and stdio.

## Documentation

- [User Guide & Reference](https://retro.moe/regenerator2000/)
- [Architecture Overview](https://retro.moe/regenerator2000/architecture/)

## License

Dual-licensed under MIT and Apache 2.0.
