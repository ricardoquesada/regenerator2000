# Changelog

All notable changes to this project will be documented in this file.

The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.0.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.0] - 2026-12-30

### Features

- **MCP Enum & Scope Tools**: Add `r2000_list_enums`, `r2000_update_scope`, and
  `r2000_remove_scope` MCP tools (36 tools total). Filter enums by project,
  global, or built-in source with precedence details. Edit or delete routine
  scopes by address, offset, or region with undo support.
- **File Browser & Menu Navigation**: Show `.raw` files in the `Open` dialog.
  Add scroll wheel support, scroll indicators, and Vim keys (`h`/`j`/`k`/`l`,
  `Home`, `End`, `PageUp`, `PageDown`) to top menu popups. Disable menu items
  that do not apply to the active pane. Block background mouse clicks while a
  menu stays open.
- **HTML Export Titles & Deterministic Projects**: Show the source filename or
  external sidecar filename in the page title of HTML exports. Save document
  feature toggles in sorted order inside `.regen2000proj` files.
- **User Log Location & Headless Safety**: Write `regenerator2000.log` to the
  per-user data directory, and show its path in `--help`. Skip configuration
  disk writes in `--headless` mode.
- **Stable 1.0 Unpacker Crate API**: Mark extensible public types
  `#[non_exhaustive]` and add builder methods on `UnpackConfig` in
  `regenerator2000-unpacker`. Hide internal emulator bus and trap tables from
  the public crate API.

### Fixes

- **CLI Validation & Container Exit Codes**: Reject `--mcp-server` with
  `--mcp-server-stdio`. Reject `--import-lbl`, `--export-lbl`, `--export-asm`,
  and `--export-html` without an input document. Also reject those flags for
  `.d64`, `.d71`, `.d81`, `.t64`, and `.crt` container images. Exit with status
  1 when an explicit container file fails to load. Require a `.regen2000proj`
  file for `--headless` and `--verify` outside MCP mode.
- **Unpacker Non-BASIC Targets & Dirty Reloads**: Skip Commodore BASIC
  zero-page setup and `SYS` stub scans on non-BASIC targets (`1541`, `1571`,
  `1581`, `Custom`). Apply confirmed unpacks on modified documents unless new
  edits occur during unpack. Reset stale selections, navigation history, and
  right-pane cursors after TUI or MCP unpacks replace the binary.
- **MCP Protocol & Live TUI Sync**: Return JSON-RPC `-32700` and `-32600`
  errors for malformed stdio lines, and stop on broken stdout pipes. Reject
  nested `r2000_batch_execute` calls, batches over 256 calls, invalid enum
  variant keys, and wrong-typed optional arguments. Accept integer and hex
  string addresses in `r2000_unpack_binary`. Refresh the Bitmap pane, status bar,
  and active dialogs after live MCP edits.
- **Disassembly, D64, & Project State**: Clamp word-per-line and text-width
  settings to at least 1. Ignore appended 35-track and 40-track D64 error-info
  trailers during sector bounds checks. Fix `File Info` end addresses and
  base-space bounds for binaries over 64 KiB. Respect the active target machine
  during `SYS` scans. Sync address-region pre-labels on rename and undo. Track
  origin, import profile, and entry-point changes as unsaved edits. Skip empty
  undo entries for empty VICE label files. Match `.regen2000proj`, `.toml`, and
  `.json` file extensions case-insensitively.
- **Dialogs, Themes, & Unicode Display**: Reject non-ASCII hex color values in
  custom theme files without a panic. Ignore modifier chords on enum dialog
  hotkeys and `Import Context` hex fields. Block `Ctrl+J`, `Ctrl+M`, and
  `Ctrl+O` newlines in single-line inputs. Fix cursor alignment on `Depacker
  Address` in `Unpack` and `Ctrl+X` casing in `Edit -> Comment`. Compute
  cursor, status-bar, and region-name widths with Unicode display width. Strip
  control characters from container picker titles. Report external URL errors
  in the status bar. Hide the `Commit` line in `About` when Git metadata is
  absent.

### Documentation

- **Accuracy, ROM Provenance, & Table Format**: Document Commodore 64 ROM
  copyright, provenance, and the `default-features = false` opt-out in
  `AUTHORS`, crate docs, and `docs/unpacker.md`. Fix ca65 unnamed scope names,
  example memory ranges, undo limits, and `crates.io` README image URLs. Align
  Markdown tables across `README.md` and `docs/`.

## [1.0.0-rc2] - 2026-12-16

### Features

- **Modal Dialog Mouse Controls**: Add mouse clicks, scroll wheel support, and
  outside-click close to `Settings`, `Import Context`, `Unpack`, `File Browser`,
  `Complete Address`, `About`, and `Comment`. Add mouse controls to
  `Manage Enums`, `Edit Enum`, `Add Variant`, `Scope`, `Address Region`,
  `Label`, and `Symbolic Offset`. Close only the active popup or sub-dialog when
  you click `[x]`.
- **Target-Aware Unpacker**: Pass the active target machine to the unpacker in
  TUI and MCP sessions instead of a fixed C64 profile. Cap MCP unpack calls at
  100 million instructions. Ignore stale unpack results when you load another
  file, start a new unpack, or keep unsaved edits.
- **Enum Reference Sync**: Update or clear enum references across annotations
  when you rename or delete a project enum, with undo support. Save a renamed
  global enum to its new file before you delete the old file.
- **Configuration & Export Safety**: Accept partial `config.toml` files, and
  copy unreadable `config.toml` or legacy `config.json` files to backups before
  reset. Write configuration files, ASM and HTML exports, and VICE label files
  atomically.
- **Security & Session Hardening**: Reject HTTP MCP requests with an `Origin`
  header, expire idle MCP sessions after one hour, and stop active SSE streams
  on shutdown. Reject project files whose uncompressed binary exceeds 16 MiB.
  Strip control characters from filenames, status text, labels, and comments
  before terminal display. Add 30-second timeouts and isolated temp directories
  to assembler verification and `unp64` runs.

### Fixes

- **Scoped Assembly & HTML Exports**: Emit scoped local names for
  mid-instruction labels inside scopes so branches assemble in 64tass, ca65, and
  KickAssembler. Close and reopen 64tass text blocks at scope boundaries, and
  assign unique names to unnamed ca65 scopes. Sanitize export filenames and
  encode colons in HTML links.
- **Unpacker Memory & Bounds**: Preserve loaded program bytes in screen RAM and
  zero page during unpack setup. Prevent address wraparound on binaries that
  reach `$FFFF`, and guard short slice reads.
- **VICE Debugger, Snapshots, & Labels**: Apply a 5-second connection timeout to
  the VICE monitor, and clear the red stop alert banner after about one second.
  Detect `C64SC` snapshots from `x64sc` as C64 automatically, and parse 21-byte
  VICE version headers. Validate imported VICE labels, skip invalid or duplicate
  entries, and combine import with analysis in one undo step.
- **Analysis, Navigation, & Undo**: Skip auto-analysis on block edits and
  address exclusions when you disable auto-analysis. Run static analysis once
  per batched flow disassembly, and skip re-analysis on undo and redo. Cap undo
  history at 500 entries. Fix backward jumps to an unexplored block before a
  code block, and prevent 16-bit address wraparound in `dis65` imports.
- **Small-Terminal Layouts & List Clicks**: Clip `Bitmap`, `Sprites`, `Charset`,
  and `Search` panes to their inner borders on small terminals. Keep `Settings`
  rows above the footer. Keep list scroll positions across clicks in
  `Apply Enum`, `Manage Enums`, and `Edit Enum`.

### Performance

- **Dialog & Large-Block Display**: Cache system config in `Document Settings`
  across frames. Cache file checksum, entropy, and packer metadata once per
  `Import Context` dialog. Query only the address range of each line for
  mid-instruction labels in large blocks.

### Documentation

- **Guides & Screenshots**: Replace core view and theme screenshots in `docs/`
  and update captions for the `v1.0.0-rc1` layout. Fix factual errors and broken
  links across `README.md`, `ROADMAP.md`, MCP tool docs, and user guides.

## [1.0.0-rc1] - 2026-12-08

### Features

- **Relocated Region Pre-Labels**: Generate automatic pre-labels (`f_XXXX`,
  `p_XXXX`, or `a_XXXX`) and incoming cross-references for referenced relocated
  regions. Include pre-labels in `Find References` (`Ctrl+X`), `Go to Symbol`
  (`Ctrl+P`), operand jumps, MCP tools, and ASM/HTML exports. Rename a pre-label
  with `l`, or clear the custom name to restore the automatic label.
- **Search, Symbols, & Cross-References**: Show match counts (for example,
  `Found 'nop' (2/3)`) and wrap notices in Disassembly search. Support `Ctrl+U`,
  `Ctrl+W`, `Up` query recall, and empty-`Backspace` exit in inline `/` search.
  Add `Shift+Enter` reverse search, case-insensitive `Alt` filter shortcuts, and
  `h`/`j`/`k`/`l` navigation to the Search dialog. Match hex addresses in `Go to
  Symbol` (`Ctrl+P`) with prefix ranking. Add access-kind filters (`All`,
  `Read`, `Write`, `Call`, `Jump`, `Offset`) with match counts to `Find
  References` (`Ctrl+X`).
- **Disassembly & Unexplored Navigation**: Double-click an instruction line in
  Disassembly View to jump to its operand target or open its cross-references.
  Bind `Alt+N` and `Alt+Shift+N` to jump to the next and previous unexplored
  block on terminals that merge `Ctrl+Shift+N` with `Ctrl+N`.
- **Modal Dialog Navigation & Mouse Support**: Add Vim navigation keys
  (`h`/`j`/`k`/`l`, `Home`/`End`, `PageUp`/`PageDown`), key-hint footers, mouse
  clicks, scroll wheel, and outside-click dismissal across modal dialogs. Add
  vertical scrolling and scroll indicators to `Document Settings`. Show the
  current directory header in `File Browser` and move to the parent folder on
  `Backspace`. Add `[1]` to `[9]` hotkeys, parent paths, and
  `Delete`/`Backspace` entry removal to `Open Recent`.
- **Window Title, Menu Bar, & Status Bar**: Sync the terminal window title with
  the active filename, an unsaved `*` indicator, and the application name. Clear
  the title on exit. Show `MCP :<port>` and `VICE: RUN` / `VICE: PAUSED` badges
  in the menu bar when connected. Disable `Edit -> Undo` and `Edit -> Redo` when
  history is empty. Show an unsaved `*` marker, a visible inline search cursor,
  and specific Undo/Redo action names in the status bar.
- **VICE Connection Persistence**: Save the last successful VICE endpoint in
  system config and pre-fill it in `Connect to VICE...`. Support IPv6 brackets
  and `Ctrl+U` clear, and keep input on one line.

### Fixes

- **Unsaved Changes Detection**: Mark projects dirty when Document Settings
  change so exit, open, and close prompts protect unsaved edits.
- **Hex Prompts & Modal Layouts**: Ignore `Ctrl` and `Alt` chords in hex
  prompts and strip leading `$` and `0x` prefixes. Add `Ctrl+U` clear to prompts
  and show `$` in the Origin prompt. Increase `File Info` and `Search` dialog
  height, wrap `Confirmation` text, and clamp right-pane width so text fits at
  `80x24`.
- **Headless CLI Validation**: Reject extensionless input paths in `--headless`
  mode so headless mode always requires a `.regen2000proj` file.

### Documentation

- **Docs & Examples**: Update `docs/analysis.md`, `docs/blocks.md`,
  `docs/keyboard_shortcuts.md`, `docs/views.md`, `docs/unpacker.md`, and
  `crates/regenerator2000-unpacker/README.md`. Refresh HTML examples in
  `docs/examples/` and update `c64_moving_tubes_lxt` to hex defaults.

## [1.0.0-rc0] - 2026-12-05

### Features

- **Project Backups & Atomic Saves**: Create a `.v1.bak` backup before a save
  overwrites a v1 `.regen2000proj` file in the v2 format. Write saved project
  files atomically so interrupted saves do not corrupt data. Show upgrade and
  backup notices in the TUI and MCP server.
- **Disassembly & Blocks Rails**: Wrap Address Regions with an outer
  double-line rail (`╔═`, `║`, `╚═`) in Disassembly View instead of per-line
  badges. Draw tree rails (`├─`, `└─`, `│`) for regions and scopes in Blocks
  View. Remove separate manual splitter rows from Blocks View and allow `|` on
  any block header.
- **Scope Header Editing**: Allow line comments (`:`) on scope headers and
  their comment rows. Allow label edits (`l`) on relocated scope headers.
- **CLI Options**: Add `--mcp-port <PORT>` to configure the HTTP MCP server
  port (default `3000`). Rename `--import_lbl`, `--export_lbl`, `--export_asm`,
  and `--export_html` to kebab-case flags (`--import-lbl`, `--export-lbl`,
  `--export-asm`, `--export-html`). Keep the underscore flags as aliases.
- **Release Packaging & Crates**: Include `SHA256SUMS.txt` checksums in GitHub
  Releases. Add `README.md` files, license texts, and `docs.rs` links to all
  published crates. Mark `UnpackResult` and `UnpackReport` non-exhaustive in
  `regenerator2000-unpacker`.

### Fixes

- **About Dialog**: Show the Git commit SHA and commit date in the About dialog
  instead of `unknown (unknown)`.
- **File Browser**: Fix a panic when files in a directory change while the file
  browser sorts them.
- **Startup & Exit Codes**: Defer log file creation until after `--help`,
  `--version`, and `--dump-*` commands finish. Return a non-zero exit code when
  the TUI exits with an error.
- **Views**: Fix an off-by-one mouse hit-test in the Hex Dump ASCII column. Fix
  swapped 1-column and 2-column headers in Sprites View.
- **Linux Release Archives**: Place the `regenerator2000` binary at the root of
  Linux `.tar.gz` archives instead of inside `target/release/`.
- **Library Crates**: Remove the global `log/max_level_info` feature from
  `regenerator2000-core` and `regenerator2000-unpacker` so downstream binaries
  keep debug and trace logs.

### Documentation

- **Docs & Examples**: Update `ROADMAP.md`, `CONTRIBUTING.md`, Disassembly and
  Blocks View guides, and CLI flag examples. Refresh HTML disassembly examples
  and remove the unused `c64_burnin_rubber_7080.html` sidecar.

## [1.0.0-beta2] - 2026-12-02

### Features

- **Address Regions (`Shift+R`)**: Map relocated code (such as overlays,
  zero-page routines, or 1541 drive code) to its runtime address. Mark
  non-addressable gaps and isolate secondary-CPU spaces. Export pseudo-PC
  directives for 64tass, ACME, ca65, and KickAssembler. Import `.dis65` address
  maps and track active overlays in the VICE debugger.
- **Routine Scopes (`r`)**: Press `r` on or inside a scope to rename, resize, or
  delete it.
- **MCP Server & Skills**: Add MCP tools for Address Regions and hex wildcard
  search. Update `r2000-analyze-*` skills to detect and map relocated code.
- **Project Format v2**: Upgrade v1 `.regen2000proj` files to v2 on load without
  data loss.

### Fixes

- **Update Checks**: Compare pre-release versions at startup (for example,
  `1.0.0-beta10` over `1.0.0-beta2`). Rank stable releases above pre-releases.

### Documentation

- **Docs**: Add guides for Address Regions and routine scopes. Fix Markdown
  tables and simplify `README.md` and `docs/`.

## [1.0.0-beta1] - 2026-11-29

### Features

- **Cartridge & CRT Support**: Load VICE `.crt` v1.0, v1.1, and v2.0 cartridges
  for C64, VIC-20, C128, and Plus/4. Support `88` C64, `11` VIC-20, `6` C128,
  and `5` Plus/4 hardware types. Show logical bank views with boot markers and
  entry points in the `.crt` bank picker. Load single-view `.crt` files directly
  from the file browser and CLI.
- **Cartridge Detection**: Detect cartridge headers for C64 (`CBM80`, Ultimax),
  VIC-20 (`A0CBM`), C128 (`CBM`), and Plus/4 or C16 (`CBM`). Load cartridges
  from `.crt`, `.prg`, `.bin`, `.raw`, `.t64`, `.d64`, `.d71`, and `.d81` files.
  Mark cartridge headers, vectors, and entry points on import. Disable C64
  `KERNAL` labels and `$E000-$FFF9` comments for Ultimax cartridges. Keep
  `$FFFA-$FFFF` vector comments and non-Ultimax `KERNAL` labels.
- **Import Context Setup**: Add a `Format` selector to choose standard or
  cartridge import profiles. Filter format options by target system. Save the
  selected profile in `.regen2000proj` files.
- **Unpacker Crate**: Provide the 6502 unpacker and 26-family packer detector as
  the standalone `regenerator2000-unpacker` crate. Include C64 ROM images under
  the optional `embedded-roms` feature.

### Documentation

- **Docs**: Move the documentation site from Read the Docs to
  `https://retro.moe/regenerator2000/`. Update documentation links in the `Help`
  menu, `README.md`, and crate manifests.
- **Unpacker Docs**: Add usage guides for the standalone crate to
  `crates/regenerator2000-unpacker/README.md` and `docs/unpacker.md`. Update the
  workspace crate overview in `docs/architecture.md`.

## [1.0.0-beta0] - 2026-11-21

### Fixes

- **Debugger**: Reset debugger state and enable `Connect to VICE...` when VICE
  closes a session. Disable active-session items in the `Debugger` menu when
  offline. Clear registers, breakpoints, and live memory on manual disconnect.
  Ignore late events from closed VICE sessions.
- **Exporter**: Emit `ca65` screen codes `$1B`-`$1F`, `$40`, and `$5B`-`$5E` as
  raw `.byte` values so `ca65` preserves exact bytes. Split `scrcode` lines at 9
  arguments to match the `cbm.mac` limit.

### Refactor / Internal

- **Public APIs (`regenerator2000-core` & `regenerator2000-tui`)**: Apply Google
  Rust style across both crates with no runtime behavior changes. Replace `bool`
  parameters and unlabeled tuples with named enums and structs. Remove `get_`
  prefixes from public getters. Use named domain lifetimes on public types.
- **Module Layout & Imports**: Keep non-leaf `mod.rs` files thin. Move
  implementation code into named submodules across `action_handlers`,
  `disassembler`, `packers`, `unpacker`, `unpacker_compare_all`, `events`, `ui`,
  `ui/menu`, and `ui/view_disassembly`. Replace inline multi-segment paths,
  nested `use` trees, and non-facade glob imports with flat `use` statements at
  module scope.
- **Documentation & Hygiene**: Add missing module and public-API rustdoc
  comments across both crates. Fix broken and redundant intra-doc links. Remove
  redundant `.clone()` calls.
- **Tests & Style Rules**: Replace `.unwrap()` and `.unwrap_err()` calls in
  tests and doc-tests with descriptive `.expect()` and `.expect_err()` messages.
  Remove redundant checks before `.expect()` calls. Document the Rust style
  rules, module layout, and strict `rustdoc` and `clippy` checks in `AGENTS.md`.

### Documentation

- **Docs**: Restructure all 20 documentation pages with summary tables, tabs,
  6502 syntax highlighting, tooltips, and tutorial screenshots. Fix wrong
  shortcuts, broken links, and callouts in the documentation. Update the Bitmap
  view screenshots to show Kitty graphics at native resolution. Simplify MCP
  tool descriptions.

## [0.9.27] - 2026-11-19

### Features

- **TUI**: Support Visual Mode (`V`), `Shift+Arrows`, `Shift+Click`, and mouse
  drag to select single or multiple sprites, characters, and bitmaps.
- **TUI**: Support all block conversions in the `Edit` menu directly from the
  Hex Dump, Sprites, Charset, and Bitmap panes.

### Fixes

- **Navigation & TUI**: Highlight the full byte range of the active sprite,
  character, or bitmap in Disassembly. Sync selections across `Tab` and
  `Alt+2`-`Alt+5` when view sync is on. Isolate selections per pane when view
  sync is off.
- **Navigation & TUI**: Clear `Shift+Arrow` selections on `Home`, `End`, and
  `G`. Clear all pane selections on `Esc` or block conversion. Fix selection
  highlights in Disassembly and Hex Dump on collapsed blocks, external equates,
  preamble lines, and scope delimiters.
- **Unpacker**: Keep unpacked binaries as raw `.byte` data until you confirm the
  Import Context dialog. Keep the entry-point disassembly toggle across the
  unpack step.

### Documentation

- **Docs**: Simplify `README.md` and the home page. Add Bitmap selection
  shortcuts to the views guide. Update the workspace agent skills.

## [0.9.26] - 2026-11-17

### Features

- **TUI**: Support Kitty, iTerm2, and Sixel terminal graphics so the About
  dialog and Bitmap pane display high-resolution images. Terminals without pixel
  graphics use half-block characters.
- **TUI**: Sync the Disassembly cursor when you navigate or scroll in the Bitmap
  pane.
- **Unpacker**: Add `ZX02`, `Compress64k/Hermit`, `Fast Packer`, `6Pack/G*P`,
  and `Spark Packer` (`26` packer families total). Expand `ByteBoozer`, `Dali`,
  and `Time Cruncher` variant detection to match `unp64` v2.42.

### Fixes

- **Unpacker**: Detect custom depacker addresses in high RAM. Compute exact
  start and end addresses from post-run pointers.
- **Navigation & TUI**: Honor cursor-sync settings on pane jumps and ignore
  `0`-`9` prefixes before `G`. Keep the exact byte address on Hex Dump 16-byte
  to 8-byte switches when sync is off.

### Documentation

- **Docs**: Simplify the architecture, unpacker, and examples guides. Update the
  views and settings docs and expand the Transmission64 2026 presentation.

## [0.9.25] - 2026-11-15

### Features

- **Analyzer / UI / MCP**: Add two-tier `SymbolicOffset` expressions (`base`,
  signed `i16` `offset`, and `OffsetRadix`) to disassembly, static analysis, and
  `.regen2000proj` files. Format offsets in `64tass`, `ACME`, `ca65`, and
  `KickAssembler` with `#<(...)` and `#>(...)` parentheses. Add
  `SymbolicOffsetDialog` (`o`, `+`/`=`, and `-`) and MCP support in
  `r2000_set_symbolic_offset`, `r2000_set_immediate_format`,
  `r2000_get_address_details`, and `r2000_get_symbols` (`kind = "derived"`).
- **Core & UI**: Resolve multiple jump targets (`OperandJumpTarget`,
  `AppState::resolve_disassembly_jump_targets`) on `.word`, `LoHiAddress`, and
  `HiLoAddress` rows. Redirect Tier 1 and Tier 2 `SymbolicOffset` targets to
  their base address. Add `JumpToOperandDialog` (`Enter`) with `[1]`-`[9]`
  hotkeys, line previews, and keyboard and mouse controls.
- **Agents & Skills**: Update `r2000-cbm-principal-swe` and the
  `r2000-analyze-*` skills with two-tier symbolic offset rules and workflows.

### Fixes

- **Navigation & MCP**: Isolate `$0000` preamble headers and `$FFFF` wraparound
  spans in `resolve_jump_content_line_index`. Keep navigation history unchanged
  until the user selects a jump target. Reject out-of-binary addresses in
  `r2000_jump_to_address`.
- **UI**: Keep the disassembly cursor and visual selection anchored via
  `DisassemblyViewAnchor` when preamble rows change.

### Refactor / Internal

- **Core & TUI**: Extract shared `ScopedInputModal` (`ScopeLock`) for
  `LabelDialog` and `SymbolicOffsetDialog`. Fix Rust 1.100 Clippy warnings and
  remove unused dependencies.

### Documentation

- **Examples**: Add the annotated 8 KB C64 Frogger project
  (`examples/c64_frogger_8k.regen2000proj` and
  `docs/examples/c64_frogger_8k.html`) and the test fixture for split RTS
  dispatch tables (`tests/6502/test_dispatch_table.regen2000proj`). Update the
  exported HTML examples.
- **Docs**: Update `docs/architecture.md`, `docs/views.md`,
  `docs/keyboard_shortcuts.md`, `docs/mcp.md`, and
  `docs/presentation/transmission64_2026.md` for symbolic offsets,
  `JumpToOperandDialog`, and MCP schemas.

## [0.9.24] - 2026-11-08

### Features

- **UI**: Add `Apply Enum...` (`e`) to the `Edit` menu when the Disassembly
  pane is active, and auto-select the first enum entry when opening or
  filtering the Apply Enum dialog.

### Fixes

- **Unpacker & TUI**: Eliminate `mos6502::cpu` per-instruction debug log I/O
  during TUI unpacking by enabling `log` `max_level_info` and ignoring the
  `mos6502` log target in `init_logging()`.
- **UI**: Allow typing `j` and `k` into the `ApplyEnumDialog` search filter
  and prevent filtered selection from landing on separator rows.

### Performance

- **Unpacker**: Speed up 6502 unpacker emulation and boundary detection by
  2.7x across the 45-binary corpus via declarative `StepFilter` hook gating,
  cached C64 4 KB banking and CIA timer bitmasks on `C64Bus`, `O(1)`
  incremental trailing-cluster trimming in `detector.rs`, and a 1,000-step
  progress callback cadence (`PROGRESS_CALLBACK_INTERVAL`).

### Documentation

- **Docs**: document `StepFilter` in `docs/unpacker.md`, and synchronize
  keyboard shortcuts across `docs/views.md`, `docs/enums.md`, and
  `docs/keyboard_shortcuts.md`.

## [0.9.23] - 2026-11-07

### Features

- **Analyzer / UI / MCP**: Add typed cross-references (`XRef` and `XRefKind`:
  `Read` `[R]`, `Write` `[W]`, `ReadModifyWrite` `[R/W]`, `Call` `[C]`, `Jump`
  `[J]`, `Offset` `[O]`) across 6502 opcodes, `FindReferencesDialog`
  (`Ctrl+X`), and MCP tools (`r2000_get_cross_references`,
  `r2000_get_address_details`).
- **MCP**: Support comment removal in `r2000_set_comment` by omitting
  `comment` or passing an empty string (`#43`).
- **Unpacker**: Add `c64_wavehero_alz64.prg` and `c64_goblin.unk.prg` fixtures
  to the declarative unpacker corpus.

### Fixes

- **Disassembler & Exporters**: Fix `64tass` (`.block`/`.bend`, `-C`) and
  `KickAssembler` (`.namespace`) enum definition formatting, disambiguate
  `PetsciiShifted` duplicate variant names (`CBM_POUND`, `ALT_CBM_POUND`),
  close lexical scopes ending at the final binary byte, resolve split-byte
  table labels via `resolve_line_label`, prevent `a`/`x`/`y` register tokens
  from linking as HTML operands, and validate 2-byte PRG load-address headers
  in roundtrip verification.
- **Analyzer & Core**: Align analyzer with 2-byte `BRK` rule, guard multi-byte
  instructions and word pairs against splitters and partial blocks, stop flow
  analysis on disabled illegal opcodes, preserve prior auto-labels on undo,
  support prefixed/unspaced/wildcard (`??`) hex search and case-insensitive
  PETSCII/Screencode search, and strip reverse-video bits in
  `screencode_to_petscii`.
- **Unpacker & Packers**: Fix `$FFFF` anchor boundary scanning, Exomizer 2.x
  snapshot refinement, TBC table boundary checks, trailing-cluster density
  trimming, post-run CPU register snapshots (`a`, `x`, `y`, `sp`), and
  `SHX`/`SHY` illegal opcode bus/CIA cycle stepping.
- **Parsers**: Fix inverted range panics in `dis65` and `t64`, cyclic
  directory sector loops in `d64`, `$FFFF` bank truncation in `crt`,
  `CARTGENERIC`/`C64MEM` ordering in `vice_vsf`, and `SYS` expression parsing
  in `basic`.
- **VICE & Action Handlers**: Retain VICE event channel receiver on
  `ViceConnectAddress`, guard zero-sized register items and `1 MiB` payload
  limits in VICE protocol decoding, fix `handle_vice_registers_get`
  disassembly PC jump resolution with external labels, convert full
  collapsed-block ranges, and fix `HexDump8` alignment and external equate
  cursor preservation.
- **MCP**: Fix block-conversion undo snapshots, `r2000_add_scope` bounds and
  duplicate-label validation, `HexDump8` selection ranges, enum rename/delete
  annotation cleanup, and JSON-RPC 2.0 notification handling.
- **UI**: Fix `{splitter}` and non-navigable row cursor placement, tall menu
  popup scrolling, multi-byte PETSCII UTF-8 string truncation, dotted-stem
  save/export extensions, dialog refresh on `StateChanged`/`ViewChanged`,
  `CommentDialog` `PageUp`/`PageDown` scrolling, `OpenRecentDialog`
  container/CRT picker routing, mouse dialog queue promotion and clean MCP
  shutdown on quit, `UIState::restore_session` cursor/pane resets, and
  modifier guards across dialogs.

### Refactor / Internal

- **Exporter & Disassembler**: Refactor ASM and HTML exporters onto a unified
  3-stage `ExportDocument` IR pipeline (`exporter/ir.rs`), unify
  `DisassemblyLine` lowering and `VisualLineCounts` across core and TUI, and
  consolidate shared 6502 operand formatting across all four assembler
  backends.
- **UI**: Unify file browser dialogs into `FileBrowserDialog`, single-line
  prompt dialogs into `PromptDialog`, and disk/tape pickers into
  `ContainerPickerDialog`; make `DocumentSettingsDialog` table-driven;
  consolidate right-pane grid navigation into `navigable.rs`; remove the
  obsolete `BitmapView` responsiveness warning; and eliminate per-frame scans
  and hot-path allocations across TUI views and dialogs.
- **Testing**: Add comprehensive unit test suites across core modules
  (`analyzer`, `assets`, `commands`, `config`, `navigation`, `parser`, `vice`,
  `utils`) and TUI dialogs, views, and layout helpers.

### Documentation

- **Docs**: Convert ASCII diagrams to Mermaid v11 across
  `docs/architecture.md`, `docs/unpacker.md`, and `docs/enums.md`, synchronize
  `docs/architecture.md`, `docs/unpacker.md`, `docs/settings.md`,
  `docs/mcp.md`, and `AGENTS.md` with post-refactor APIs, remove MathJax
  dependencies, and rewrite module, item, and inline documentation across
  `regenerator2000-core` and `regenerator2000-tui` in ASD-STE100 Simplified
  Technical English.

## [0.9.22] - 2026-10-31

### Features

- **MCP**: Add support for MCP `2026-07-28` server discovery
  (`server/discover`) and subscription lifecycle (`subscriptions/listen`) in
  `rmcp` 3.8.0.
- **MCP**: Add block type filter aliases (`PETSCII`, `Screencode`, and
  snake_case identifiers) to `r2000_get_blocks`.
- **Agents & Skills**: Add `r2000-cbm-principal-swe` Commodore 8-bit / MOS
  6502 reverse-engineering agent and refactor `r2000-analyze-program` into a
  2-tier MapReduce coordinator.

### Fixes

- **Core**: Fix `Shift+Up` / `Shift+Down` range selection conversion and
  scoping, Blocks pane collapse target resolution, and search matching inside
  collapsed blocks.
- **UI**: Unify TUI search dispatch through `AppAction::FindNext` /
  `AppAction::FindPrevious`, sync `UIState` before action execution, and fix
  Disassembly View shortcuts (`Alt+Up`/`Alt+Down`, `'N'`, `'V'`, `'E'`,
  `'I'`).
- **UI**: Fix `Ctrl+*` / `Alt+*` modifier shadowing across views and
  synchronize keyboard shortcut metadata across menus, dialogs, and
  documentation.
- **MCP**: Bind TCP listener before emitting `McpServerStarted` so port-bind
  conflicts are preserved in the TUI status bar.
- **MCP**: Wrap analysis and modification tool responses in MCP
  `CallToolResult` payloads, remove duplicate `$` address prefixes, and
  isolate `--headless` mode from user config state.

### Refactor / Internal

- **Performance**: Index scope boundaries (`BTreeMap`/`BTreeSet`) in
  `AnnotationManager` for `O(log S)` lookups, optimize `compress_block_types`,
  and window `BlocksView` rendering to the visible viewport.
- **Testing**: Add 3-pillar end-to-end keyboard shortcut verification suite in
  `regenerator2000-tui`.
- **Dependencies**: Upgrade `rmcp` to `3.8.0`, `mos6502` to `0.10.1`, `base64`
  to `0.23.1`, and `opener` to `0.9.0`.

### Documentation

- **Docs**: Add comprehensive rustdoc module overviews, item documentation,
  and algorithmic invariant comments across `state/`, `view_blocks.rs`, and
  `view_disassembly/render.rs`.

## [0.9.21] - 2026-10-29

### Features

- **Unpacker**: Add Antiram Packer, TSCrunch, 1001 Card Cruncher, and
  MC-Cracken unpacker support.
- **Unpacker**: Add MOS 6526 CIA 1 & CIA 2 timer emulation and C64 `$00`/`$01`
  processor port banking with I/O write protection.
- **Unpacker**: Add 3-tier unpacker corpus oracle (`unpack_corpus.toml` /
  `unpack_baseline.toml`) and rewrite `unpacker_compare_all` with `--update`,
  `--check`, and `--markdown` modes.
- **State**: Add project schema versioning (`schema_version`) to
  `.regen2000proj` files.
- **Tools**: Add `c64ref` (pagetable) to Regenerator 2000 asset converter
  utility.

### Fixes

- **Unpacker**: Fix Exomizer 3.02+ entry point detection, zero-page tracking,
  and timeouts.
- **Unpacker**: Fix TSCrunch depacker output end address calculation.
- **Unpacker**: Fix entry point override for direct machine code jumps.
- **Parser**: Fix BASIC `SYS` line expression parsing and deduplicate `SYS`
  evaluation into `parser::basic`.
- **Core**: Fix address bounds checking and metadata calculation for full 64
  KiB binaries.
- **UI**: Restore Disassembly View keyboard shortcuts and Jump to Operand.
- **UI**: Fix double history push on address jump navigation.
- **UI**: Fix Import Context dialog right border offset caused by emoji width.

### Changes

- **Analyzer**: Update default entropy warning threshold to `7.4`.

### Refactor / Internal

- **Unpacker**: Refactor 6502 unpacker to an explicit 2-phase `RunState` state
  machine (`Machine`, `MemoryBus` with `DirtyBitmap`/`WrittenBitmap`, and
  `BoundSource` boundary resolution) and declarative `PackerSpec` registry.
- **Unpacker**: Make unpacker system-agnostic via `TargetSystem` methods and
  unify TUI and MCP post-unpack initialization in
  `AppState::apply_unpacked_prg`.
- **Core**: Decompose `core.rs` into modular domain action handlers
  (`action_handlers/`) and `disassembler.rs` into a multi-module
  `disassembler/` subsystem.
- **State**: Consolidate sparse per-address metadata into `AnnotationManager`
  and replace `System(String)` with a strongly-typed `TargetSystem` enum.
- **Error Handling**: Standardize domain error hierarchy with `thiserror`
  (`CoreError`).
- **MCP**: Re-categorize MCP tools into modular submodules under `mcp/tools/`.
- **Testing & CI**: Add multi-assembler roundtrip verification tests,
  deterministic unpacker fuzz tests, and enforce `--all-targets` in Clippy.

### Documentation

- **Docs**: Rewrite `README.md` and `docs/` in ASD-STE100 Simplified Technical
  English and update `docs/architecture.md` and `docs/unpacker.md` for the
  declarative unpacker and `unpacker_compare_all` CLI workflow.

## [0.9.20] - 2026-07-11

### Features

- **Unpacker**: Add TBC Multicompactor and ECA Compactor unpacker support.
- **Unpacker**: Add custom unpack parameters support to TUI and MCP.
- **UI**: Add packer info and Unpack button to Import Context dialog.
- **UI**: Merge Unpack Binary menu entries into a single dialog item.
- **UI**: Add options to start and stop MCP server from File menu.

### Fixes

- **Unpacker**: Fix Exomizer 3 address boundaries and simulate raster beam
  sync.
- **Unpacker**: Remove hardcoded C64 dependencies from the unpacker.

### Refactor / Internal

- **Project**: Fix typo in AUTHORS.

### Documentation

- **Unpacker**: Update unpacker documentation for unp64 parity and MCP tool.

## [0.9.19] - 2026-07-06

### Features

- **Unpacker**: Add classic and demoscene packer signature database detection
  (Dali, TinyCrunch, Exomizer, ByteBoozer, etc.).
- **UI**: Add File Info dialog to display binary information, origin address,
  and entropy.
- **UI**: Add overwrite confirmation dialog for save and export operations.
- **CI**: Add crates.io release workflow pipeline.

### Fixes

- **Unpacker**: Fix entry point resolution for BASIC stub and ROM landing
  addresses.
- **Unpacker**: Fix MC-Cracken Compressor, ByteBoozer 2, Exomizer v3, and
  in-place 2-pass depackers (TinyCrunch) to match unp64 output.
- **Unpacker**: Support dynamic entry points and end address detection in Dali
  depacker.
- **Unpacker**: Fix unpacking errors on longer programs by expanding max
  instruction bounds.

### Refactor / Internal

- **Crate Manifests**: Add homepage and documentation links to crate
  manifests.
- **Dependencies**: Upgrade cargo dependencies.

### Documentation

- **Unpacker**: Document unpacker edge cases against unp64.
- **MCP**: Update MCP documentation with Claude Code setup and CLI examples.
- **Docs**: Fix formatting in architecture documentation, views, keyboard
  shortcuts, and terminology.

## [0.9.18] - 2026-05-31

### Features

- **MCP**: Add `r2000_disassemble` tool for disassembling a range of
  addresses.
- **MCP**: Add `r2000_unpack_binary` tool to unpack compressed binaries and
  update cursor after unpacking.
- **MCP**: Add `r2000_set_immediate_format` tool with low/high byte format
  support.
- **MCP**: Add binary entropy tracking to `r2000_get_binary_info`.
- **Hexdump**: Implement `SetBytesBlockByOffset` action for byte-level block
  editing.
- **CLI**: Add `--dump-enum-files` command and documentation for custom global
  enums.
- **Unpacker**: Preserve document properties and settings on binary unpack.
- **Analysis**: Enable automatic code block labeling and analysis during
  binary unpacking via MCP.

### Changes

- **MCP**: Update program analysis skill with pre-analysis entropy and
  unpacking steps.

### Documentation

- **README**: Add quick-start guide for AI agents and links to example
  documentation and showcase gallery.
- **Docs**: Re-organize documentation structure.
- **Views**: Fix sprite and character view cycle descriptions in keyboard
  shortcut tables.
- **Hexdump**: Add link to original hexdump color source in `views.md`.

### Agent / Skills

- **Skills**: Improve `r2000-analyze-blocks`, `r2000-analyze-symbol`, and
  `r2000-analyze-routine` skill workflows.
- **Skills**: Update program analysis skill with rolling subagent limit and
  pre-analysis steps.
- **Config**: Add `.mcp.json` configuration file for Regenerator MCP
  integration with Claude CLI.

### Examples

- **C64**: Add VIC-II Colors enum to Burnin' Rubber and Moving Tubes.
- **VIC-20**: Add PetsciiShifted enum usage to Omega Race.
- **C64**: Add more labels, enums, and comments to Moving Tubes.

## [0.9.17] - 2026-05-24

### Features

- **Enums**: Implement three-tier enum management and CRUD operations.
- **Enums**: Track enum definition source files to persist naming and location
  during updates.
- **Enums**: Three pre-built enums: VIC colors, VIC-II Colors, PETSCII shifted
  characters.
- **Labels**: Add labels for entity coordinate and enemy speed mask memory
  addresses.

### Fixes

- **Project**: Reorder project feature flags and update cursor addresses.

### Changes

- **Symbols**: Rename Screen and Color RAM symbols to coordinates.

### Refactor / Internal

- **Tests**: Add direct disassembly and data formatting tests to enum_tests.

### Documentation

- **Docs**: Document Enums and Binary Unpacker features.
- **Docs**: Remove enum requirements specification document.

### Examples

- **VIC-20**: Better names in example and added PetsciiShifted data types to
  Omega Race example.
- **Examples**: Update exported games and added more labels/comments/enums.
- **C64**: Moving tubes uses enums.
- **C128**: Updated C128 example.

## [0.9.16] - 2026-05-18

### Features

- **Unpacker**: Add 6502 emulation-based binary unpacker with live progress in
  status bar. The unpacker works in two phases. Phase 1 unpacks the code and
  data to memory using the CPU's execution. Phase 2 unpacks the code and data
  to memory using the CPU's execution. Based on logic from unp64.
- **UI**: Replace String input with TextArea in search dialog for advanced
  text manipulation.
- **UI**: Expand entropy warnings and adjust dialog dimensions for better
  multi-line readability.

### Changes

- **UI**: Move 'Unpack Binary' from Tools to File menu.

### Documentation

- **Docs**: Add guideline prohibiting automatic git commits.
- **Credits**: Add credit for unp64 by iAN CooG in AUTHORS and README.

### Tests

- **Unpacker**: Add Frogger and additional unpacker test files.
- **Tests**: Rename existing test assets for consistency.

### Examples

- **C128**: Add C128 Hero Is Back example project with labels and comments.

## [0.9.15] - 2026-05-11

### Features

- **Sprites/Charset Views**: Add mouse click/drag-to-select and cross-pane
  selection sync.
- **Sprites/Charset Views**: Update view toggles to cycling behaviors with
  multiple view modes.
- **Sprites View**: Add 2-column sprites view mode with scrolloff and grid
  navigation.
- **Charset View**: Add 4-column charset view mode with dynamic grid layout.
- **Hexdump View**: Implement cycling hex dump views between 8 columns, 16
  columns, and hidden.
- **Navigation**: Add keyboard shortcuts for navigating unexplored blocks.

### Fixes

- **Labels**: Remove dead dual-label logic for external ZP/absolute addresses.

### Changes

- **MCP**: Rename `r2000_get_analyzed_blocks` to `r2000_get_blocks`.

### Documentation

- **README**: Expand supported systems list, add screenshots, and fix typo.
- **MCP**: Update MCP analysis phases to include rolling subagent execution
  and refined symbol classification logic.
- **Contributing**: Update contribution guidelines with refined coding
  standards and clarified CI test environments.
- **Docs**: Update architecture documentation link in CONTRIBUTING.md.
- **Docs**: Update skills link in index.md to point to the full repository
  URL.
- **Docs**: Update project description to highlight automated AI analysis
  workflows and bundled skills.
- **Keyboard Shortcuts**: Update minimap position, add scope nudging, remap
  immediate formatting keys, and add search shortcuts.

### CI

- **Audit**: Add retries to CI cargo audit job.

### Examples

- **C128**: Update Hero Is Back project analysis with subagents.

## [0.9.14] - 2026-05-07

### Features

- **Search**: Add regex search support to TUI dialog and MCP server.
- **MCP**: Add `r2000_search_disassembly` tool for searching disassembly
  output.
- **Labels**: Add `r_` (Return) label type for RTS/RTI targets.
- **Import**: Trigger auto-analysis during context import.
- **Import**: Label entry point as `start` during context import disassembly.
- **UI**: Implement automatic synchronization of right pane cursors to
  disassembly address.

### Fixes

- **HTML Export**: Skip `ExternalFile` detection for external-label definition
  lines.
- **HTML Export**: Fix line comment alignment and spacing.
- **Disassembly**: Fix collapse (`Ctrl+K`) ignoring splitters in data blocks.
- **KickAssembler**: Fix screencode roundtrip for non-letter chars
  `$00`/`$1B`-`$1F` for KickAsm.

### Changes

- **Terminology**: Rename "Platform" back to "System" throughout codebase,
  labels, docs, and UI.
- **Labels**: Update symbol naming conventions to use `zp_` prefix for Zero
  Page and underscored prefixes for improved searchability.
- **Disassembly View**, **ASM/HTML Export**: Flatten external labels into
  single sorted list with legend.
- **Disassembly View**, **ASM/HTML Export**: External Labels and its comments
  aligned with code.
- **HTML Export**: Reduce exported file size by ~20%.
- **UI**: Remove origin address display from status bar to simplify UI layout.
- **UI**: Reorganize settings dialog layout with logical groupings.

### Documentation

- **Architecture**: Update documentation for label naming conventions,
  expanded parser support, TOML-based theme system, and event system.
- **Systems**: Rename `docs/platforms.md` to `docs/systems.md` and update
  terminology.
- **FAQ**: Update disk image track counts and remove entropy section.
- **README**: Update platform list, disk image formats, and data type
  definitions.
- **Analysis**: Clarify address exclusion levels and refine MCP analysis phase
  descriptions.

### Agent / Skills

- **Skills**: Update `r2000-analyze-program` skill with "start" entry point
  identification, rolling window parallel processing, and improved routine
  detection for NMI/IRQ handlers.
- **Skills**: Simplify routine detection for `p_XXXX` labels by including all
  code-block pointers.

### Examples

- **C64/C128/Plus4**: Update example projects with additional labels and
  documentation.

## [0.9.13] - 2026-05-03

### Features

- **Configuration**: Migrate configuration format from JSON to TOML with
  automatic legacy file conversion.
- **Themes**: Move built-in themes from Rust code to embedded TOML assets; add
  custom theme support via TOML files.
- **Disk Images**: Add support for D71 80-track, and D64 42-track disk images.
- **Hexdump**: Implement byte-value color palettes and updated hex dump UI
  layout for improved readability.
- **Charset**: Show cursor address in charset view title and improve cursor
  visibility.
- **Labels**: Add centralized label validation and helper for setting user
  labels with duplicate name detection.
- **CLI**: Display config directory path in `--help` output.
- **UI**: Add Delete key to exclude external addresses from analysis.

### Fixes

- **Labels**: Exclude external addresses from being marked as unexplored in
  disassembly view.

### Changes

- **Labels**: Update label naming convention to use underscored prefixes
  (`s_`, `j_`, `zpf_`, `p_`, `f_`, `a_`) for improved searchability.
- **Platform**: Rename 'system' to 'platform' across the codebase.

### Refactor / Internal

- **Hexdump**: Remove entropy visualization from hexdump view.

### Documentation

- **Analysis**: Add analysis documentation and update label prefix references.
- **Settings**: Update settings documentation with platform-specific system
  label and analysis options.
- **CLI**: Add `--dump-system-config-files` CLI documentation and system
  config override workflow.
- **Themes**: Move custom theme documentation from install.md to themes.md.

### Tools

- **Verifier**: Add verifier tool for project binary reproducibility checks.

### Agent / Skills

- **Skills**: Add `r2000-analyze-program` orchestration skill for full-program
  analysis.
- **Skills**: Generalize `r2000-analyze-symbol` and `r2000-analyze-routine`
  instructions by removing platform-specific C64 references.
- **Skills**: Update subroutine and data symbol naming conventions in analysis
  skill documentation. Also, they should not ask user for confirmation.

### Examples

- **C64**: Updated Burnin' Rubber, Kikstart, and Moving Tubes with additional
  labels, comments, and project metadata.

## [0.9.12] - 2026-04-27

### Features

- **Debugger**: Added TED chip register dump view for the Commodore Plus/4
  platform.
- **CLI**: Added `--export_html` command-line option; `--mcp-server` and
  `--headless` are now mutually exclusive.
- **UI**: Added `Ctrl+Enter` and `Alt+Enter` as alternative shortcut for
  newline in Comment dialog.
- **UI**: Added C64 boot-screen easter egg to About dialog with blinking
  cursor, typing animation, and auto-close.
- **UI**: Added `handle_tick` mechanism to UI widgets for auto-close
  functionality.

### Fixes

- **Labels**: Preserve `label_type` when renaming external labels; external
  labels now belong to correct group.
- **HTML Export**: Cross-references now rendered in external label definition
  lines.
- **HTML Export**: External labels exported with correct grouping.
- **Platform**: Improved system comment consistency across different
  platforms; better "excluded" handling for platforms.

### Changes

- **Labels**: Renamed `exclude_comments_from_well_known` to
  `exclude_well_known_labels` with updated semantic.

### Refactor / Internal

- **Rust**: Enforced `must_use_candidate`, `missing_errors_doc`,
  `missing_panics_doc` clippy lints.
- **Rust**: Applied modern Rust best practices and documented them in
  `AGENTS.md`.
- **Dependencies**: Updated dependencies.
- **HTML Export**: Updated CSS layout for code cells.

### Examples

- **C64**: Annotated Burnin' Rubber with additional labels, comments, and
  documentation.
- **VIC-20**: Extensive analysis and annotations for Omega Race.
- **Plus/4**: Added Kikstart Plus/4 example project with labels and comments.
- **PET**: Updated Lode Runner example with annotations.

## [0.9.11] - 2026-04-22

### Features

- **UI**: Added mouse click-to-cursor and drag-to-select support in the line
  comment dialog.

## [0.9.10] - 2026-04-22

### Features

- **Navigation**: Added "Jump to next/prev unexplored block" to the Jump menu.
- **Disassembly**: Force a new line when a side comment is present on an
  grouped block.
- **HTML Export**: Added support for opening external documentation and
  examples links via browser.
- **Analysis**: Fixed automatically displayed x-refs for split tables.

### Fixes

- **Disassembly**: Fixed `.fill` not emitted when preceded by non-matching
  bytes in same block.
- **UI**: Adjusted mnemonic column width for improved side-comment alignment.
- **File Dialog**: Correctly show parent directly.
- **Dependencies**: Updated dependencies to fix security vulnerabilities in
  CI.
- **Platform**: VIC-20 system labels/comments now correctly identified and
  displayed in Document Settings Dialog.

### Refactor / Internal

- **UI**: Updated search dialog to use persisted UI state for query and
  filters.
- **MCP**: Added strict input validation for MCP handler parameters.
- **Rust**: Applied Clippy fixes for Rust 1.96.0.

### Examples / Research

- **VIC-20**: Extensive reverse engineering and documentation for the Omega
  Race cartridge.
- **C64**: Annotated Burnin' Rubber collision system routines and tables.

## [0.9.9] - 2026-04-15

### Features

- **Disassembly**: Add `.fill` directive support for contiguous identical byte
  runs (configurable threshold, default 8); runs are suppressed when a
  cross-reference, line-comment, or side-comment is present at any interior
  address. Assembler-specific directives: `.fill` (64tass, KickAssembler),
  `!fill` (ACME), `.res` (ca65).
- **UI**: Add drag-to-select and Shift+Click mouse selection in the
  disassembly view.
- **HTML Export**: Show assembler-specific build instructions in the HTML
  export header.
- **HTML Export**: Add clickable hyperlinks to example disassembly files from
  assembler homepage links.
- **MCP**: Rename and extend `r2000_get_symbols` and `r2000_get_comments`
  tools with optional address-range and type filters.
- **Document Settings**: Add `Fill run threshold` option (0 = disabled) to the
  Document Settings dialog with left/right arrow and direct-edit support; max
  value 64.

### Fixes

- **HTML Export**: Fix x-ref relative address link alignment in disassembly
  output.
- **Document Settings**: Fix navigation bounds and number input dialog in
  Document Settings.

### Documentation

- **Settings**: Document the Fill run threshold option with per-assembler
  directive table and 64tass example.
- **Architecture**: Update architecture docs to reflect HTML/verification
  exporters and the Import Context dialog.
- **Examples**: Add detailed comments and labels to Moving Tubes and PET Lode
  Runner example projects.

### Agent / Skills

- **Skills**: Refine `r2000-analyze-routine` and `r2000-analyze-basic` skill
  workflows.

## [0.9.8] - 2026-04-11

### Features

- **UI**: Implement interactive cursor navigation and text editing
  capabilities in all dialog prompts.
- **HTML Export**: Added assembler homepage hyperlinks to generated HTML
  headers.
- **HTML Export**: Improved aesthetics to match GitHub themes and implemented
  clickable instruction anchors.

### Fixes

- **Core**: Split transient export paths for ASM and HTML configurations.
- **Core**: Prevent internal side comment propagation in nested Address
  blocks.

### Documentation

- **Examples**: Updated descriptions and links for C64 and PET projects.

## [0.9.7] - 2026-04-10

### Features

- **HTML Export**: Added standalone HTML external file modules, inline
  hyperlink navigation, anchors, theme toggling, anchors, variable links, and
  dynamic layout logic.
- **Import**: Automatically suggest entry points by parsing SYS addresses in
  multi-line BASIC PRGs.
- **Navigation**: Added support for directory navigation history and parent
  folder rules in open dialogs.
- **Agent**: Added skill to parse BASIC tokens.

### Fixes

- **UI**: Added hex prefix (`$`) to addresses across the status bar.
- **UI**: Centered position contexts automatically for input prompts in
  full-range address modal windows.
- **Core**: Fixed context-level splitter handling in raw-analysis blocks.
- **Blocks**: Synchronized UI navigation contexts efficiently for blocks
  sharing duplicative base addresses.

### Refactor / Internal

- **Exporter**: Modularized formatting rules into independent files (asm /
  html).
- **Exporter**: Delegated formatting of native inclusions to formatter
  definitions instead of maintaining hardcoded match constraints.
- **Refactor**: Replaced raw string platform formats with constants natively.
- **Refactor**: Restrict recent project contexts to `.regen2000proj` files.

## [0.9.6] - 2026-04-04

### Features

- **Import**: Automatically detect platform from VSF header and suggest entry
  point by parsing SYS address in PRG files.
- **Import**: New Import Context dialog that asks for Platform, Origin, Entry
  Point when importing a new file.
- **UI**: Added local/global scope selection to the label dialog.
- **UI**: Implemented mouse interaction for the minimap to navigate the
  disassembly view.

### Fixes

- **UI**: Fixed `LocalOrGlobalAddr` label heuristic and visual equates for
  .dis65.

### UI / UX

- **UI**: Made minimap cursor color theme-dependent.

### Documentation

- **User Guide**: Added documentation for local vs. global label scoping and
  cleaned up formatting in tutorial and FAQ.
- **User Guide**: Updated screenshots in documentation.

### Refactor / Internal

- **Refactor**: Centralized PRG parsing and refactored container formats.
- **Refactor**: Used strongly-typed `Platform` for suggested platforms.
- **Refactor**: Removed redundant manual session restoration logic in favor of
  `ui_state.restore_session`.

## [0.9.5] - 2026-03-31

### Features

- **Project**: Added support for 6502bench (`.dis65`) project files.
- **Navigation**: Added support for "Disassemble address" (keyboard shortcut
  'd') and flow analysis for code block detection.
- **UI**: Added a high-precision horizontal minimap bar with sub-character
  precision ticks.
- **UI**: Added configurable default block type and updated TUI settings menu.
- **UI**: Dim unexplored code blocks in disassembly view.

### Fixes

- **UI**: Fix block type color consistency in minimap bar.
- **UI**: Update cursor position after analysis.

### Documentation

- **User Guide**: Updated tutorial, settings, and roadmap to reflect new
  features and keyboard shortcuts.
- **Roadmap**: Expanded phase 5 scope and added platform-specific v1.x
  releases.

## [0.9.4] - 2026-03-26

### Features

- **Debugger**: Highlight changed register, memory, and vector values in the
  debugger view by comparing with previous state.
- **Exporter**: Place long labels on their own row in exported `.asm` files
  for better readability.

### Fixes

- **UI**: Show the offending address and valid range in the status bar when
  jump-to-address or jump-to-line targets are out of range (e.g. `Address
  $FE00 out of range ($0801-$2800)`).
- **Exporter**: Fix screencode and PETSCII roundtrip for ca65 and
  KickAssembler by emitting problematic characters as raw hex bytes.

### Documentation

- **User Guide**: Updated keyboard shortcuts, documented memory dump and scope
  features, and fixed settings shortcut mapping.
- **User Guide**: Added ca65 warning about one-pass assembler limitations.

### Refactor / Internal

- **Assembler**: Moved scope resolution separator to assembler-specific
  formatters instead of hardcoding.

## [0.9.3] - 2026-03-23

### Features

- **Debugger**: Added memory dump viewer to the debugger UI.
- **Scopes**: Added comprehensive support across 64tass, ca65, and
  KickAssembler. Scope is like a namespace, think of ".proc" / ".endproc" in
  ca65.
- **Scopes**: Added TUI support for adding, renaming, and deleting scopes with
  proper indentation, splitters, gutters, boundaries, and default
  `scope_{ADDRESS}` auto-generated labels.
- **MCP Server**: Added `r2000_add_scope` MCP tool.
- **UI**: Improved text input widgets with full cursor movement and editing
  capabilities for document settings and labels.
- **UI**: Simplified splitter rendering in disassembly view.

### Fixes

- **UI**: Fix disassembly view arrow display bugs.
- **Navigation**: Store correct external label addresses in navigation history
  instead of default addresses.
- **Stability**: Fix dependency vulnerabilities in `rustls-webpki`.
- **Undo/Redo**: Fix redundant undo actions by grouping state and analysis
  commands.

### Documentation

- **API**: Added comprehensive module-level documentation and enforced clippy
  lints for core and TUI crates.
- **User Guide**: Documented the new Scope feature and updated keyboard
  shortcuts.
- **Examples**: Updated example projects to demonstrate scopes, local labels,
  and new features.

### Refactor / Internal

- **Testing**: Added unit tests for overlapping and nested scopes checking.

## [0.9.2] - 2026-03-16

### Features

- **UI**: Added a check to avoid drawing bookmark tags on wrapped label lines
  to reduce visual noise.

### Refactor / Internal

- **Crate Renaming**: Renamed internal crates `regenerator-core` and
  `regenerator-tui` to `regenerator2000-core` and `regenerator2000-tui` for
  consistency with the project name.
- **Documentation**: Updated all documentation and agent instructions to
  reflect the new crate names and structure.

## [0.9.1] - 2026-03-15

### Features

- **UI**: Added a new TUI logo.

### Refactor / Internal

- **System Assets**: Relocated system definition assets to
  `regenerator2000-core` for better separation of concerns and added new
  system configurations.

## [0.9.0] - 2026-03-15

### Major Architectural Refactor

- **Core/TUI Separation**: The project has been restructured into a
  multi-crate workspace:
  - `regenerator2000-core`: Contains all UI-agnostic logic, including state
    management, disassembler, analyzer, commands, and the MCP server.
  - `regenerator2000-tui`: Contains the terminal user interface logic,
    widgets, and event loop.
  - `regenerator2000`: The main binary crate that ties everything together.
- **Improved Data Flow**: Transitions to a cleaner unidirectional data flow
  where the UI dispatches semantic `AppAction`s, which are then applied to the
  `AppState` via a command system with full undo/redo support.
- **Type Safety**: Introduced `Addr` and `Platform` newtypes to improve type
  safety and ensure consistent memory address handling throughout the
  codebase.
- **MCP Migration**: Relocated the MCP server to the core crate, making it
  available for programmatic access without requiring the TUI.

### Features

- **UI Enhancements**:
  - Implemented "smart jump" logic in the disassembly view to minimize
    unnecessary scrolling when the target address is already visible.
- **Analysis**: Refactored disassembler arrow computation for improved
  efficiency and accuracy.
- **Theme Previews**: Added screenshots of available themes to the
  documentation.

### Fixes

- **UX**: Fixed dialog confirmation and closing logic to ensure consistent
  behavior across all modal windows.
- **MCP**: Fixed bounds checking for the `set_data_type` MCP tool.
- **Stability**: Refined Clippy rules and fixed several minor stability issues
  discovered during the architectural refactoring.

### Documentation

- **Architecture**: Comprehensive update of the architecture documentation,
  including new Mermaid diagrams and descriptions of the crate structure.
- **Project Documentation**: Added `AGENTS.md` and updated `CONTRIBUTING.md`
  with new project instructions and best practices.

## [0.8.8] - 2026-03-09

### Features

- Feature: **Settings**: Control automatic analysis via `auto_analyze` setting;
  removed file-type-based auto-analysis on file open.
- Feature: **VICE Debugger**: Display watchpoint stop reason in debugger view.
- Feature: **Events**: Introduce `EventOutcome` enum to control event loop flow
  with dedicated `KeyEvent` and `MouseEvent` handling.

### Fixes

- Fix: **Testing**: Use default `SystemConfig` in `AppState::new()` to fix test
  flakiness from environment bleed.
- Fix: **Security**: Update `quinn-proto` to 0.11.14 to fix RUSTSEC-2026-0037.

### Refactor / Internal

- Refactor: **Events**: Centralize dialog closing logic by adding
  `closes_dialog` to `MenuAction`.
- Refactor: **VICE**: Extract VICE message parsing logic into dedicated typed
  functions and structs in `vice/protocol.rs`.
- Refactor: **Disassembler**: Simplify handler function signatures with new
  `HandleArgs` struct.
- Refactor: **Main**: Add utility functions for file classification, CLI
  validation, image loading, batch operations, and roundtrip verification.
- Refactor: Apply widespread code quality improvements and address Clippy
  warnings.
- Chore: Exclude docs/tests/agent files not needed for crates.io packaging.

## [0.8.7] - 2026-03-07

### Features

- Feature: **UI**: Long labels are now rendered on their own line above the
  instruction to preserve indentation.
- Feature: **VICE Debugger**: Visual indicators for breakpoints and watchpoints
  (flashing status line, terminal bell).
- Feature: **CLI**: Added `--vice` flag to auto-connect to VICE binary monitor
  on startup.

### Fixes

- Fix: **UI**: Centered text in the unsaved changes confirmation dialog.

### Documentation

- Docs: Documented `--vice` CLI flag in README and `docs/debugger.md`.
- Docs: Expanded `CONTRIBUTING.md` and added `cargo audit` to CI.

### Refactor / Internal

- Test: Added comprehensive test coverage for parsers, formatters, VICE
  protocol, themes, and config.

## [0.8.6] - 2026-03-06

### Features

- Feature: **Themes**: Added Nord, Catppuccin Mocha, and Catppuccin Latte
  themes.
- Feature: **Themes**: Default theme changed to Dracula; added left/right arrow
  cycling in theme selector.
- Feature: **UI**: Added blinking cursor to all input dialogs.
- Feature: **Project**: Added version field and migration logic to
  `.regen2000proj` file format.

### Fixes

- Fix: **UI**: Improved dialog UX consistency (theming, centering, dead code
  cleanup).
- Fix: **UI**: Added `$` prefix to Jump To Address dialog for hex clarity.

### Changes

- Chore: Migrated to ratatui 0.30.0.

### Documentation

- Docs: Updated themes and settings documentation for 9 themes, Dracula
  default, and new UX features.
- Docs: Updated CLI section in README.

## [0.8.5] - 2026-03-05

### Features

- Feature: **Export**: Support for undocumented (illegal) opcodes in export and
  verify.
- Feature: **CLI**: Added `--assembler` flag to override assembler format in
  headless mode.
- Feature: **CLI**: Integrated `clap` crate for robust command-line argument
  parsing with `--help` and shell completions.
- Feature: **MCP**: `get_binary_info` tool now hints whether the binary uses
  undocumented opcodes.
- Feature: **UI**: Added Gruvbox Light theme.
- Feature: **Release**: Added Linux ARM64 (aarch64) binary builds.

### Fixes

- Fix: **ACME Exporter**: Fixed zero-page address handling that caused byte
  mismatches during roundtrip verification.
- Fix: **ACME Exporter**: Fixed illegal opcode mnemonics for ACME assembler
  compatibility.
- Fix: **Stability**: Replaced `println!`/`eprintln!` with logging macros to
  prevent TUI corruption.

### Documentation

- Docs: Added themes documentation page with screenshots.
- Docs: Documented `--verify` CLI option and assembler setup requirements.
- Docs: Added KickAssembler `KICKASS_JAR` environment variable instructions.

### Changes

- Chore: Track `Cargo.lock` for reproducible binary builds.

## [0.8.4] - 2026-03-03

### Features

- Feature: **Search**: Added filter checkboxes to the search dialog for
  granular control.
- Feature: **Analyzer**: Added analysis hints with cross-instruction pattern
  detection.
- Feature: **Export**: Added roundtrip export verification (export → assemble
  → diff).
- Feature: **UI**: Check for new version and display it in the top-right
  corner.

### Fixes

- Fix: **Stability**: Eliminated all `unwrap`/`panic` from production code,
  added parser fuzz tests.

### Refactor / Internal

- Refactor: **Search**: Centralized search logic into `state/search.rs`.
- MCP: Simplified search encoding to `text` and `hex`.

### Documentation

- Docs: FAQ and tutorial heavily improved.

## [0.8.3] - 2026-03-01

### Features

- Feature: **VICE Debugger**: Shift+F2 shortcut opens dialog to toggle
  breakpoints.
- Feature: **VICE Debugger**: Show 6502 hw vectors info for all platforms.
- Feature: **VICE Debugger**: Show 6510 registers when platform is C64 / C128.
- Feature: **VICE Debugger**: Show VIC/CIA registers when platform is C64 /
  C128.
- Feature: **UI**: Hexdump view supports selecting columns, not just rows.

### Fixes

- Fix: **Hexdump**: Fixed hexdump and disassembly synchronization issues.
- Fix: **Disassembler**: Export to ASM and view disassembler fixes.

### Documentation

- Docs: Added VICE note that both VICE and Regenerator must run the same
  binary.
- Docs: View documentation fixes, reordered content, and added more keyboard
  shortcuts.
- Examples: Updated example projects.

### Refactor / Internal

- Agent: Added `CLAUDE.md` and merged `AGENTS.md` into it.

## [0.8.2] - 2026-02-28

### Documentation

- Docs: Updated `index.md` and `tutorial.md` with comprehensive VICE debugger
  workflow and documentation.
- Examples: Added more detailed comments and descriptions to example projects.

### Refactor / Internal

- MCP: Simplified MCP server tools by consolidating and renaming them to reduce
  context and improve agent reliability.
- Agent: Updated `r2000-analyze-blocks`, `r2000-analyze-symbol`, and
  `r2000-analyze-routine` skills to follow best practices and provide better
  analysis context.

## [0.8.1] - 2026-02-25

### Features

- Feature: **Line Comment**: `Ctrl+Enter` / `Ctrl+J` creates a new line within
  the comment dialog (multi-line support).
- Feature: **Line Comment**: Keyboard shortcuts for inserting separator
  comments (dashes, equals, mixed) from within the dialog.
- Feature: **Dialogs**: Save As, Export As, and Export VICE Labels dialogs now
  pre-fill the filename with the current project name.
- Feature: **UI**: Application handles terminal resize events and repaints
  correctly.

### Fixes

- Fix: **LoHi/HiLo Words**: Words no longer resolve to addresses even when a
  word value matches an existing label address.
- Fix: **Cross-references**: Cross-references now work correctly on relative
  address sub-indices.
- Fix: **T64 Picker**: File picker handles "noisy" (non-printable) characters
  in T64 filenames gracefully.

### Documentation

- Docs: Updated settings and views documentation (indentation, Blocks View
  ordering, Debug View added).
- Examples: Added more detailed comments and descriptions to example projects.

## [0.8.0] - 2026-02-23

### Features

- Feature: **VICE Debugger**: Comprehensive support for VICE remote debugging.
  - Debugger view with CPU status, stack, and registers information.
  - Breakpoints and Watchpoints support.
  - Execution controls: Continue, Step Into, Step Over, Step Out, Run to
    Cursor.
  - Live Disassembly View
- Feature: **Open Recents**: Added "Open Recent" support for quickly accessing
  recent files.
- Feature: **UI**: Mouse click on blocks in Blocks View now updates the
  Disassembly View cursor.
- Feature: **Settings**: Added description field to Document Settings.
- Feature: **MCP**: `get_binary_info` tool now includes the filename,
  description and platform to aid agent tasks.

### Changes

- UI: Removed "switch view" from MCP as it is not currently implemented.
- UI: Improved navigation in the Document Settings dialog.
- UI: Minor cosmetic fixes in keyboard shortcut dialogs.

### Fixes

- Fix: Keyboard shortcuts handling simplified and corrected for the Debugger
  integrations (F6, F7, etc).
- Fix: Addressed duplicate issues with initial breakpoint on connection.

### Documentation

- Docs: Added comprehensive VICE debugger documentation and screenshots.
- Docs: Updated MCP documentation to reference Antigravity.
- Examples: Updated descriptions for example projects.

## [0.7.2] - 2026-02-18

### Features

- Feature: **Disassembly View**: Improved arrow visualization for jump
  instructions (restored full arrows).

### Documentation

- Docs: Improved documentation structure and readability (MkDocs, Homepage, and
  Tutorials).

### Refactor / Internal

- Agent: Added `r2000-analyze-symbol` and `r2000-analyze-blocks` skills.
- Agent: Renamed skills to use `r2000` prefix to avoid conflicts.
- Agent: `r2000-analyze-routine` skill now uses platform expertise.
- MCP Server: `get_binary_info` tool now returns platform information.
- MCP Server: Comments tool fix (removed automatic `;` prefix).
- Agent: Added `update-keyboard-shortcuts` skill for maintaining consistency.

## [0.7.1] - 2026-02-17

### Features

- Feature: **Bookmarks**: Added bookmark support.
  - `Ctrl+B`: Toggle bookmark at current address
  - `Shift+Ctrl+B` / `Alt+B`: Open Bookmark dialog to navigate between
    bookmarks
- Feature: **MCP Server – Address Details**: Added `r2000_get_address_details`
  tool to retrieve detailed information about a specific memory address.
- Feature: **MCP Server – Batch Execute**: Added batch execute support,
  allowing multiple MCP tool calls to be dispatched in a single request.
- Feature: **MCP Server – Cursor Navigation**: MCP clients can now drive the
  UI by jumping to an address (`r2000_set_disassembly_cursor`), with history
  preserved for undo/redo.

### Fixes

- Fix: **Menu**: Added missing "Pack Hi/Lo / Lo/Hi address" entries (`[` / `]`)
  to the Edit menu, enabled when an LDA/LDX/LDY immediate-mode opcode is
  selected.

### Documentation

- Docs: MCP documentation fixes and embedded YouTube video. Updated supported
  tools.

### Refactor / Internal

- Agent Skills: Added `verify-mcp`, `add-mcp-tool`, `update-mcp-docs` and
  `analyze-routine` agent skills.

## [0.7.0] - 2026-02-16

### Features

- Feature: **MCP Server Support**: Added comprehensive Model Context Protocol
  (MCP) server support for programmatic access.
  - HTTP and stdio transport modes
  - Tools for disassembly manipulation, memory search, block operations, and
    project management
  - Resources for accessing binary data, disassembly, and hexdump views
  - Support for undo/redo operations via MCP
  - Hexadecimal address support
- Feature: **CRT Support**: Enhanced CRT (Cartridge) file handling.
  - Bank picker dialog to choose which bank to analyze
  - CRT type display in dialog picker
- Feature: **T64 Support**: Added T64 file picker dialog.
- Feature: **D64 Enhancements**: Improved D64 file picker dialog.
  - Added entropy column
  - Display start and end addresses for files
- Feature: **Navigation**: Allow navigating on top of comments, relative
  addresses, and other "sub_index" addresses.

### Changes

- TAP support was temporarily added and then removed. Proper TAP support
  requires handling different loaders. Users should convert TAP files to .prg
  format first.

### Fixes

- Fix: **Pack Hi/Lo**: Corrected reversed hi/lo and lo/hi packing in single
  line.
- Fix: **Navigation**: Multiple disassembly navigation fixes.
  - Mouse click now sets cursor correctly
  - Landing on an address with subindex updates highlight correctly
  - Page Up/Down have consistent increment/decrement behavior
- Fix: **File Loading**: Only load supported file extensions, fail with error
  otherwise. Also prevents crash when cursor is >= new loaded file size.
- Fix: **UI**: Honor "right pane none" setting with minor fixes to address
  representation.

### Examples

- Examples: Enhanced example projects with more detailed comments from Claude.

### Documentation

- Docs: Added MCP Server documentation.

### Refactor / Internal

- Testing: Added unit tests for MCP server.

## [0.6.6] - 2026-02-11

### Security

- Feature: macOS binary is code-signed and notarized.

## [0.6.5] - 2026-02-10

### Features

- Feature: **Line Comments**: Line comments now also function as splitters,
  breaking code blocks.
- Feature: **Navigation**: Added Page Up/Down support in Open File dialog.
- Feature: **Charset View**: Page Up/Down now advances 10 lines instead of 10
  characters for faster navigation.

### Changes

- UI: **Disassembly View**: Adjusted label and opcode spacing to provide more
  room for labels.
- UI: **Dialogs**: Improved sizing for single-row input dialogs.
- Shortcuts: **LoHi/HiLo**: Changed keyboard shortcuts for LoHi/HiLo word
  tables to `,` and `.` (was `t` and `T`).

### Fixes

- Fix: **State**: Clearing all state when opening a new file from an existing
  session.
- Fix: **Disassembly**: Correct cursor behavior when converting blocks
  involving addresses.

### Examples

- Examples: More detailed comments in example projects (joystick reading).

## [0.6.4] - 2026-02-08

### Features

- Feature: **D71 Support**: Added support for D71 disk images (70 tracks,
  double-sided).
- Feature: **D81 Support**: Added support for D81 disk images (80 tracks, 40
  sectors per track).
- Feature: **40-Track D64**: Added support for 40-track D64 disk images.

### Changes

- UI: **Document Settings Dialog**: Reorganized settings dialog with dynamic
  options at the bottom.

### Fixes

- Fix: Settings: **Default Platform**: Default platform is "Commodore 64", was
  broken in previous version.

### Performance

- Performance: **Event Handling**: Further optimizations to event handling and
  rendering pipeline.

### Refactor / Internal

- Refactor: **Embedded Config Files**: System configuration files are now
  embedded in the binary for easier distribution.
- Refactor: **Disk Parser**: Unified D64/D71/D81 parsing logic with `DiskType`
  enum.

### Examples

- Examples: Renamed `burnin_rubber` example to `c64_burnin_rubber` for clarity.

## [0.6.3] - 2026-02-07

### Features

- Feature: **Complete Address Dialog**: Added dialog to complete missing Hi/Lo
  or Lo/Hi byte when only one line is selected (Edit menu).

### Performance

- Performance: **Rendering Loop**: Optimized screen rendering to occur only
  once per event, eliminating unnecessary redraws.

### Fixes

- Fix: **Settings Dialog**: Improved navigation in Document Settings dialog.

### Documentation

- Docs: Added source code links in architecture documentation.
- Docs: Added missing dialogs to architecture documentation.
- Docs: Improved keyboard shortcuts documentation formatting.

### Refactor / Internal

- Refactor: Consolidated system configuration files - merged separate `.txt`
  files (comments, excludes, labels) into unified `.json` files for each
  platform.
- Refactor: Updated asset loading to support consolidated `.json` configuration
  files.

## [0.6.2] - 2026-02-05

### Features

- Feature: **Entropy View**: Added entropy visualization column in HexDump view
  to help identify compressed/encrypted data.
- Feature: **Labels**: Added standard C64 labels for KERNAL, BASIC, and Zero
  Page (including NMI, RESET, IRQ vectors).
- Feature: **Config**: Automatic configuration backup if loading fails.
- Feature: **UI**: Circular navigation in D64 file picker.
- Feature: **Analysis**: If the file has high entropy, displays a warning that
  it might be compressed.

### Fixes

- Fix: **Labels**: Resolved issues with label duplication and priority.
- Fix: **External Labels**: Fixed display issues for external labels.
- Fix: **Stability**: Added terminal restoration handler in case of crash.
- Fix: **Navigation**: Improved "Jump to Address" (Enter key) behavior.

### Documentation

- Docs: Updated documentation for Blocks ("e" type), Settings, and Views.
- Docs: Added information about Immediate mode representations (lo/hi byte).

## [0.6.1] - 2026-02-01

### Features

- Feature: Support for .d64 disk images. Supports picking a .prg file from
  within the disk image.
- Feature: CLI: Added `--export_asm` and `--export_lbl` command line options.
- Feature: Bitmap view: Screen RAM address is now configurable.

### Changes

- Settings: "BRK single byte" is now enabled by default.
- UI: Hexdump default view mode is now "Screencode shifted".

### Documentation

- Docs: Added comprehensive "Mini Tutorial" walkthrough.
- Docs: Added graphics and updated tutorials section.
- Docs: Blocks documentation updated with tabs for each supported assembler.
- Docs: Updated keyboard shortcuts documentation.

### Fixes

- Fix: Splitter and collapsed blocks improvements.

### Refactor / Internal

- Refactor: `state.rs` split into multiple submodules (types, settings,
  project, app_state).
- Refactor: Large methods in `disassembler.rs` moved to separate modules.
- Refactor: Graphics code moved to its own file.
- Testing: Added comprehensive CPU module tests.

## [0.6.0] - 2026-01-30

### Features

- Feature: Support for LoHi and HiLo word block type. Keyboard shortcuts 'T'
  and 'Shift+T'.
- Feature: Export VICE labels to `.lbl` format (File -> Export -> Export VICE
  Labels)
- Feature: Import VICE labels from `.lbl` files (--import_lbl command line
  option)
- Feature: Go to Symbol dialog (Ctrl+P) - navigate to labels by name
- Feature: File dialogs remember last used paths
  - Export As remembers last used filename
  - Save/Export/Import remember last used folders
- Feature: Status bar shows filename for Save, Export, Import, and Open
  operations
- Feature: File dialogs include file extensions in the dialog
- Feature: Alt+F keyboard shortcut to open File menu
- Feature: Alt+H keyboard shortcut to open Help menu
- Feature: Keyboard shortcuts for Edit Menu and Search Menu

### Changes

- The keyboard shortcut for PETSCII Text changed from 'T' to 'P'.

### Fixes

- Fix: Splitter and collapsed blocks work correctly together
- Fix: Arrow visualization improvements - fixed passthrough arrows, eliminated
  "ghost" arrows
- Fix: Keyboard shortcuts requiring Shift key now work correctly on Windows
- Fix: Find References dialog only enabled when focus is on Disassembly view

### Documentation

- Docs: Initial MkDocs integration with ReadTheDocs hosting
- Docs: Architecture documentation updated with all current components
- Docs: Architecture diagram converted to Mermaid format
- Docs: Improved ca65 assembler documentation
- Docs: Added Settings dialog documentation
- Docs: Keyboard shortcuts now use pymdownx.keys extensions for better
  formatting
- Docs: Added FAQ and Views documentation
- Docs: Added logo and favicon for documentation site

### Settings

- Settings: Changed default for sync views (disabled by default)

### Examples

- Examples: Updated example projects with improved annotations

## [0.5.2] - 2026-01-26

### Fixes

- Fix: cargo fmt fixes

## [0.5.1] - 2026-01-26

### Features

- Feature: Mouse support
  - Click on menu expands submenu
  - Close dialogs with mouse
  - File -> Exit works with mouse
  - Navigation with scroll wheel / touchpad two-fingers
- Feature: External labels support
  - Rename labels from external addresses
  - Navigate in external label references
- Feature: Menu -> Edit -> Set Label added
- Feature: Better navigation in Keyboard Shortcut dialog (Page Up, Page Down,
  Ctrl+D, Ctrl+U)

### Fixes

- Fix: Jump to address works correctly when address has associated lines and
  subindex
- Fix: Search lands in correct subline
- Fix: Crash when setting block type on empty range
- Fix: Don't allow setting labels in external labels that start with comment
- Fix: Close About dialog faster with mouse

### Refactor

- Refactor: Renamed `comment_address` to `external_label_address`
- Refactor: Reduced duplicate code between disassembler.rs and
  view_disassembly.rs
- Refactor: Move logic whether opcode should have arrows to cpu.rs
- Refactor: Cross-reference function factored out
- UI: X-ref with more than supported displayed as "..."

## [0.5.0] - 2026-01-24

- Feature: Find Reference dialog (Ctrl+x)
- Feature: Bitmap Viewer with High-Res and Multicolor support.
- Feature: Settings: Auto-analyze on file open (enabled by default)
- Feature: Settings: Sync between Disassembly and Hexdump, Sprites, Charset,
  Bitmap and Blocks views (enabled by default)
- Feature: Partial bitmap and sprites rendering support
- Feature: Visual selection mode in HexDump, Sprites, and Charset views
- Feature: Search:
  - Hex byte pattern search with wildcards
  - Omni search now includes PETSCII and screencodes
- Feature: Press 'b' in side panels to convert to bytes
- Feature: pressing Enter in right-side pane, updates cursor in Disassembly
  view.
- UI: Updated Keyboard Shortcut dialog
- UI: Reordered options in Settings dialog
- UI: Don't show addresses if there are no bytes
- Performance: Image caching for faster rendering (Bitmap view)
- Navigation: Move up/down skip lines without "real bytes"
- Settings: Config: "Patch BRK" enabled by default
- Docs: Updated User Guide with illegal opcodes, patch brk, and command line
  options explanations
- Docs: README fixes and Discord channel correction
- Fix: Jump to collapsed line works correctly

## [0.4.1] - 2026-01-20

- Fix: Works in Windows
- Fix: Add alternative keyboard shortcuts for Windows
- Fix: cursor at end of line, even for default comment
- Refactor: dialog code simplified

## [0.4.0] - 2026-01-19

- Pane view: Added "Blocks" view, that shows the different blocks.
- Formatters: Added support for KickAssembler and ca65
- Refactor: created Widget concept where views and dialog inherits from it.
- Refactor: each view and each dialog has its own file
- Fix: Improve selection and cursor movement in disassembly view
- Fix: Improve input handling code: each view handles their own keyboard
  shortcuts.

## [0.3.0] - 2026-01-09

- Added user_guide.md
- Added block splitters
- Added support for collapsed blocks
- Added support for searching within comments
- Added 'm' keyboard shortcut to toggle shifted/unshifted charset modes
- Improved arrow visualization in disassembly (removed "ghost" arrows, better
  styling)
- Improved keyboard shortcuts reliability
- Fixed valid tests altering global configuration (`last_project_path`)
- Fixed search cursor positioning logic
- Fixed 64tass export regression
- Fixed ACME exporter for acum opcodes (ror, rol, lsr, asl)

## [0.2.2] - 2026-01-06

- Update keyboard shortcuts (again, sorry)
- Fix "Patch BRK": was not generating labels
- Fix indentation for relative addresses
- Fix dangling "addresses" generated by illegal opcodes
- Fix "Enter" key in Hex/Charset/Sprite views updating Disassembly cursor

## [0.2.1] - 2026-01-05

- Added support for Charset view: single color and multicolor
- Added support for Sprites view: single color and multicolor
- Added support for undocumented opcodes
- Improved keyboard shortcuts
- Added support for relative addresses in disassembly
- Added support for renaming relative address labels
- `Enter` key in Hex/Charset/Sprite views updates Disassembly cursor
- Improved BRK instruction disassembly
- Fixed Cross-reference comment placement

## [0.1.2] - 2026-01-04

Initial public version
