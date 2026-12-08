# Roadmap - Regenerator 2000

## 🎯 Vision

Regenerator 2000 aims to be the ultimate interactive disassembler for retro computing systems.
Our philosophy is **visual fidelity and system-native idioms**.
We do not want to just say "we support Commodore 64" because it uses a 6502;
we want the disassembler to _understand_ each target system—its memory maps,
its specific graphics modes, custom chips, and hardware registers.

To achieve this without compromising code quality, the core architecture has been modernized with a zero-cost
`TargetSystem` domain model, modular action handlers, unified sparse address metadata (`AnnotationManager`), and a
standalone `regenerator2000-unpacker` crate.

---

## 📅 Development Status & Phases

### ✅ Shipped: Commodore 8-Bit Machine Suite (v0.9.x)

Full native support for the entire Commodore 8-bit machine family is **100% Shipped**:

- **Commodore 64 (C64)**: Full RAM/ROM banking, VIC-II, SID, CIA 1/2, PETSCII/Screencode.
- **Commodore 128 (C128)**: MMU banking, 80-column VDC, BASIC 7.0 ROM vectors.
- **VIC-20**: Unexpanded & expanded RAM configurations, VIC-I character maps.
- **Plus/4 & C16**: TED chip memory maps, 121-color palettes, BASIC 3.5.
- **PET (BASIC 2.0 and 4.0)**: Monochrome PETSCII, non-standard memory origins.
- **Commodore 1541**: Drive memory map, VIA `$1800`/`$1C00`, and DOS ROM comments (`1571`/`1581` profiles included).
- **Containers & Snapshots (`D64`/`D71`/`D81`/`T64`/`VSF`/`dis65`)**: Disk and tape extraction, C64 VICE snapshots, and SourceGen `.dis65` import.

---

### 📦 v1.0 - Polishing & Stability (`v1.0.0-rc1`)

_Current stage: `v1.0.0-rc1` (next: `1.0.0` GA)_

- [x] Standalone `regenerator2000-unpacker` crate with 26-family packer detection and optional `embedded-roms`.
- [x] Cartridge and `.crt` v1.0–v2.0 support across C64, VIC-20, C128, and Plus/4.
- [x] Address Regions (`Shift+R`) for relocated overlays, gaps, physical pre-labels, and secondary-CPU spaces, plus Routine Scopes (`r`).
- [x] Project Format v2 with automatic `.v1.bak` backups and atomic project saves.
- [x] MCP server for automated AI agent collaboration (stdio and HTTP transports, 33 tools, 6 resources).
- [x] Roundtrip assembler verification (`--verify`) across 64tass, ACME, KickAssembler, and ca65.
- [ ] Final QA, screenshot updates, and `v1.0.0` release.

---

### 🏗️ v2.0 - Plugin System Architecture

To scale to non-Commodore systems cleanly without code duplication:

- **Decoupled System Definitions**: Abstract `TargetSystem` memory maps, I/O registers, and ROM definitions into plugin
  descriptors.
- **Modular Visual Views**: Abstract Charset, Sprites, and Bitmap renderers to accommodate non-Commodore pixel ratios
  and palette formats.
- **Custom Unpacker Extensions**: Expose trait-based unpacker interfaces for third-party packers.

---

### 🕹️ Phase 3 - Expanding the 6502 Family

Once the v2.0 plugin architecture is in place:

- **Apple II / IIe**: Text, Lo-Res, and Hi-Res graphics visualization.
- **NES (Nintendo Entertainment System)**: PPU visualization, Pattern/Name tables, CHR ROM.
- **Atari 8-bit family** (2600 / 400 / 800 / XL / XE): TIA/ANTIC/GTIA graphics visualization.
- **BBC Micro & Oric-1**: System memory maps and character renderers.

---

### 🚀 Phase 4 - 65xx Architecture Extensions

- **65C816** (Apple IIgs / SNES): 16-bit registers, 24-bit linear addressing.
- **CSG 4510** (Mega65 / Commodore 65): Quad-banking and extended instruction sets.

---

### 🌌 Phase 5 - 68k & Beyond

- **Motorola 68000 (68k)** (Commodore Amiga 500/1000/1200): Copper/Blitter visual state tracing and 32-bit disassembly.
