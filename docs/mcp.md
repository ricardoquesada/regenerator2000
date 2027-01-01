---
icon: material/robot-outline
description: Connect AI assistants like Claude Code and Antigravity via HTTP/SSE or stdio MCP with structured tools and reverse-engineering skills.
---

# MCP Integration

Regenerator 2000 includes a **Model Context Protocol (MCP)** server. AI assistants such as **Antigravity** and **Claude Code** can inspect memory, trace subroutines, rename symbols, and mark blocks inside your active project.

Through MCP, an assistant can:

**Read**
: Disassembly listings, raw memory hexdumps, block maps, labels, comments, and typed cross-references.

**Modify**
: Labels, comments, symbolic offsets, immediate formats, scopes, enums, Address Regions (overlays, gaps, target pins), splitters, and block types. Every edit pushes to the undo stack.

**Navigate & Analyze**
: Jump the TUI cursor to symbols or addresses, search memory or disassembly, run recursive flow analysis, and unpack compressed binaries.

/// details | What is MCP?
type: info

The Model Context Protocol (MCP) is an open standard that lets AI models call structured tools and read resources exposed by local applications. See [modelcontextprotocol.io](https://modelcontextprotocol.io) for the protocol specification.
///

---

## Transport Modes

| Mode                                        | CLI Flag                                                                | Endpoint / Transport        | Best For                                                                             |
| :------------------------------------------ | :---------------------------------------------------------------------- | :-------------------------- | :----------------------------------------------------------------------------------- |
| **HTTP (Streamable / SSE)** _(Recommended)_ | `--mcp-server` _(optional `--mcp-port <PORT>`, `--headless` skips TUI)_ | `http://127.0.0.1:3000/mcp` | Live pair reverse-engineering where the AI updates the TUI in real time              |
| **Stdio (Headless)**                        | `--mcp-server-stdio` _(implies `--headless`)_                           | Standard I/O subprocess     | Automated pipelines or clients (like Claude Desktop) that start the server on demand |

---

## Setup & Configuration

!!! tip "Video Walkthrough"

    [:material-youtube: Watch the MCP Setup & Demo Video](https://www.youtube.com/watch?v=_HW2d7kNCQw){ .md-button }

### 1. Start the Server

Start Regenerator 2000 with `--mcp-server` **before** starting your AI client so the client connects at startup:

```bash title="Terminal"
regenerator2000 --mcp-server your_project.regen2000proj
```

### 2. Connect Your Client

=== "Claude Code"

    Register the HTTP server from your terminal:

    ```bash
    claude mcp add -t http regenerator2000 http://127.0.0.1:3000/mcp
    ```

    /// details | Manual JSON config (`claude.json`)
        type: example

    ```json title="claude.json"
    {
      "mcpServers": {
        "regenerator2000": {
          "type": "http",
          "url": "http://127.0.0.1:3000/mcp"
        }
      }
    }
    ```

    ///

=== "Antigravity CLI"

    Register the HTTP server globally with `agy`:

    ```bash
    agy mcp add regenerator2000 http://127.0.0.1:3000/mcp --scope user -t http
    ```

    /// details | Manual JSON config (`~/.gemini/antigravity/mcp_config.json`)
        type: example

    ```json title="~/.gemini/antigravity/mcp_config.json"
    {
      "mcpServers": {
        "regenerator2000": {
          "serverUrl": "http://127.0.0.1:3000/mcp",
          "headers": {
            "Accept": "application/json, text/event-stream",
            "Content-Type": "application/json"
          }
        }
      }
    }
    ```

    ///

---

## Common Workflows

Click through typical prompts to see which MCP tools the assistant orchestrates behind the scenes:

=== "Analyze a Routine"

    > *"Analyze the routine at $C000. It checks sprite collisions. Rename variables and add comments that explain the logic."*

    The assistant calls `r2000_read_region` and `r2000_get_address_details` around `$C000`, traces control flow and hardware reads (like `$D01E`), and adds names and comments with `r2000_set_label_name` and `r2000_set_comment`.

=== "Separate Code vs. Data"

    > *"Scan $2000–$4000. Disassemble valid code sequences, mark tables as bytes, and mark strings as PETSCII."*

    The assistant inspects raw bytes and existing regions via `r2000_read_region` and `r2000_get_blocks`, then applies classifications in bulk using `r2000_disassemble` and `r2000_set_data_type` (`"code"`, `"byte"`, or `"petscii"`).

=== "Trace Cross-References"

    > *"Find every `JSR $FFD2` (CHROUT) call and comment the character value loaded before each call."*

    The assistant queries `r2000_get_cross_references` for `$FFD2`, reads the preceding `LDA #$XX` instructions at each call site, and annotates each caller with `r2000_set_comment`.

=== "Semantic Navigation"

    > *"Jump to the high score table."* / *"Go to the interrupt handler."*

    The assistant searches labels and comments via `r2000_get_symbols` or `r2000_search_disassembly`, resolves the target address, and moves your live TUI cursor there with `r2000_jump_to_address`.

---

## Agent Skills

**Skills** are reusable workflow playbooks stored in `.agent/skills/` that guide AI agents through multi-step reverse engineering.

```bash title="Copy skills into your analysis workspace"
cp -r .agent/skills/r2000* /path/to/your/project/.agent/skills/
```

```text title="Expected directory layout"
your_project/
└── .agent/
    └── skills/
        └── r2000-analyze-blocks/
            └── SKILL.md
```

!!! note "Claude Code users"

    Claude Code loads skills from `.claude/` instead of `.agent/`. Create a symlink so both clients share the same skill folders:

    ```bash
    ln -s .agent .claude
    ```

### Recommended Workflow

Run the individual skills in order, or run **`r2000-analyze-program`** to orchestrate them in parallel with subagents:

| Skill                   | Scope                                                         | Example Prompts                                           |
| :---------------------- | :------------------------------------------------------------ | :-------------------------------------------------------- |
| `r2000-analyze-program` | Full program (orchestrates the individual skills in parallel) | _"Analyze this program"_, _"Full analysis"_               |
| `r2000-analyze-basic`   | Tokenized Commodore BASIC header & `SYS` entry                | _"Analyze BASIC"_, _"Decode BASIC header"_                |
| `r2000-analyze-blocks`  | Macro partitioning into code, text, and tables                | _"Analyze blocks"_, _"Classify the program"_              |
| `r2000-analyze-routine` | Single subroutine control flow and header comments            | _"Analyze this routine"_, _"What does this function do?"_ |
| `r2000-analyze-symbol`  | Single address/variable cross-references & naming             | _"Analyze this label"_, _"What is this variable?"_        |

/// details | Skill details: `r2000-analyze-program`
type: note

Coordinates BASIC decoding, block classification, relocated-region discovery, and parallel subagent analysis of routines and symbols:

1. **Phase 0 — Gather Context:** Reads binary metadata, entropy, existing Address Regions (`r2000_list_regions`), blocks, symbols, and comments.
2. **Phase 1 — Decode BASIC & Classify Blocks:** Runs `r2000-analyze-basic` on BASIC headers and `r2000-analyze-blocks` across undefined byte-offset slices. Creates relocated Address Regions when workers detect copy loops.
3. **Phase 2 — Analyze Routines:** Collects unanalyzed subroutines (`s_XXXX`, uncommented `JSR` targets, `p_XXXX` pointers in `Code` blocks, and `start`) keyed by `(region_id, address)` or `offset`. Spawns parallel subagents running `r2000-analyze-routine`.
4. **Phase 3 — Analyze Symbols:** Collects unanalyzed data symbols (`zpp_`, `zpf_`, `zpa_`, `p_`, `f_`, `a_`, `e_`) grouped within the same region or space. Spawns parallel subagents running `r2000-analyze-symbol`.
5. **Phase 4 — Save & Report:** Saves the project and summarizes analyzed routines, Address Regions, renamed symbols, and ambiguous regions.
///

/// details | Skill details: `r2000-analyze-basic`
type: note

Decodes tokenized Commodore BASIC lines at the system BASIC start address:

1. Resolves the BASIC start address from `r2000_get_binary_info` (`$0801` C64, `$1C01` C128, `$1001`/`$0401`/`$1201` VIC-20, `$0401` PET, `$1001` Plus/4 & C16).
2. Walks the 16-bit next-line pointer chain until the `$00 $00` end-of-program marker.
3. Formats next-line pointers as `address`, line numbers as `word`, and token payloads as `byte` blocks.
4. Adds decoded BASIC statements as side comments and disassembles unmarked `SYS` targets.
///

/// details | Skill details: `r2000-analyze-blocks`
type: note

Scans a memory range (or the full binary) and converts regions into block types:

1. Reads the target address/offset range via `r2000_get_binary_info`, `r2000_list_regions`, and `r2000_get_blocks`.
2. Traces code from entry points, locates text strings, detects data tables, and classifies remaining blocks. Maps copied code spans with `r2000_set_region` and pins ambiguous targets with `r2000_set_target_region`.
3. Applies block conversions in batches via `r2000_batch_execute` (disambiguating overlays via `start_offset`/`end_offset` or `region_id`).
4. Inserts splitters via `r2000_toggle_splitter` to separate adjacent tables of the same type.
5. Labels and comments notable regions (entry points, strings, jump tables), then summarizes classified blocks, created regions, and flags ambiguous ranges.
///

/// details | Skill details: `r2000-analyze-routine`
type: note

Documents a single subroutine by inspecting instructions, cross-references, and memory accesses (scoped by `region_id`/`offset` when inside an overlay):

1. Identifies start and end addresses (entry point to `RTS`, `JMP`, or `RTI`) and checks `r2000_list_regions` when needed.
2. Decodes instruction flow, loops (including copy-and-relocate loops mapped via `r2000_set_region`), KERNAL calls, and hardware register accesses.
3. Inspects cross-references to determine call context and pins ambiguous overlay targets with `r2000_set_target_region`.
4. Analyzes zero-page variables and memory operands.
5. Summarizes purpose, inputs, outputs, and side effects, then adds a header line comment and renames the routine label.
///

/// details | Skill details: `r2000-analyze-symbol`
type: note

Determines the role of a memory address or label from its cross-references and usage patterns (supporting `region_id`/`offset` scoping):

1. Identifies target address (and optional `region_id`/`offset`), current label, and target platform.
2. Checks whether the address maps to a hardware register, ROM entry point, isolated external symbol, or relocated `PreLabel` physical source (`r2000_set_region`).
3. Inspects cross-references to classify read, write, and read-modify-write patterns and pins ambiguous overlay callers via `r2000_set_target_region`.
4. Classifies the symbol as a pointer, flag, loop counter, or state variable.
5. Renames variables (`snake_case`) or constants (`UPPER_CASE`) and documents data flow via `r2000_set_comment`.
///

---

## Available Resources

| Resource URI            | MIME Type                  | Contents                                                                             |
| :---------------------- | :------------------------- | :----------------------------------------------------------------------------------- |
| `binary://main`         | `application/octet-stream` | Raw PRG payload (including 2-byte load address header) as base64                     |
| `disassembly://current` | `text/x-asm`               | Complete disassembled text of the active binary                                      |
| `hexdump://current`     | `text/plain`               | Formatted memory hexdump of the active binary                                        |
| `symbols://current`     | `application/json`         | User, system, auto-generated, region pre-labels, and derived global symbolic offsets |
| `comments://current`    | `application/json`         | All user line and side comments                                                      |
| `blocks://current`      | `application/json`         | All memory block classifications and byte ranges                                     |

---

## Available Tools

Expand any tool below to inspect its full description and argument schema.

### Inspection & Reading

| Tool                                                        | Summary                                                                                                                                                |
| :---------------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------- |
| [`r2000_get_binary_info`](#r2000_get_binary_info)           | Return origin address, size, target platform, filename, description, entropy (>7.4 suggests compression), and undocumented opcodes flag.               |
| [`r2000_get_blocks`](#r2000_get_blocks)                     | Return all memory blocks with their address ranges, byte offsets, and types (Code, Byte, Word, Address, text, split tables, External File, Undefined). |
| [`r2000_read_region`](#r2000_read_region)                   | Return disassembly or hexdump text for a specific memory range.                                                                                        |
| [`r2000_read_selected`](#r2000_read_selected)               | Return disassembly or hexdump text for the active UI selection, or the row under the cursor when no selection is active.                               |
| [`r2000_get_address_details`](#r2000_get_address_details)   | Return detailed information about a specific memory address or byte offset: instruction semantics, cross-references, labels, comments, and block type. |
| [`r2000_get_symbols`](#r2000_get_symbols)                   | Return defined labels (user, system, auto, and derived symbolic offsets) and their addresses.                                                          |
| [`r2000_get_comments`](#r2000_get_comments)                 | Return user-defined comments and their addresses with optional filters (including 'offset', 'region_id', 'start_offset', and 'end_offset').            |
| [`r2000_get_cross_references`](#r2000_get_cross_references) | Return a list of addresses that reference the given address or byte offset (for example, JSR, JMP, or load/store instructions).                        |

/// details | `r2000_get_binary_info` — Return origin address, size, target platform, filename, description, entropy (>7.4 suggests compression), and undocumented opcodes flag.
    type: abstract
    attrs: {id: r2000_get_binary_info}

Return origin address, size, target platform, filename, description, entropy (>7.4 suggests compression), and undocumented opcodes flag.

_No arguments._
///

/// details | `r2000_get_blocks` — Return all memory blocks with their address ranges, byte offsets, and types (Code, Byte, Word, Address, text, split tables, External File, Undefined).
    type: abstract
    attrs: {id: r2000_get_blocks}

Return all memory blocks with their address ranges, byte offsets, and types (Code, Byte, Word, Address, text, split tables, External File, Undefined). Respects splitters and address region boundaries.

| Argument     | Type      | Required | Description                                                                               |
| :----------- | :-------- | :------: | :---------------------------------------------------------------------------------------- |
| `block_type` | `string`  |    No    | Optional filter to return only blocks of a specific type. Case-insensitive.               |
| `offset`     | `integer` |    No    | Optional 0-based byte offset in raw_data to return only the block containing that offset. |
| `region_id`  | `integer` |    No    | Optional address region ID (>= 1) to return only blocks inside that region.               |
///

/// details | `r2000_read_region` — Return disassembly or hexdump text for a specific memory range.
    type: abstract
    attrs: {id: r2000_read_region}

Return disassembly or hexdump text for a specific memory range. Provide 'start_address'/'end_address' (with optional 'region_id') or 'start_offset'/'end_offset'.

| Argument        | Type      | Required | Description                                                                 |
| :-------------- | :-------- | :------: | :-------------------------------------------------------------------------- |
| `end_address`   | `integer` |    No    | End address (inclusive), decimal.                                           |
| `end_offset`    | `integer` |    No    | Optional inclusive end 0-based byte offset in raw_data.                     |
| `region_id`     | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses.       |
| `start_address` | `integer` |    No    | Start address (inclusive), decimal.                                         |
| `start_offset`  | `integer` |    No    | Optional inclusive start 0-based byte offset in raw_data.                   |
| `view`          | `string`  |    No    | The view to return. Default: 'disasm'. Allowed values: `disasm`, `hexdump`. |
///

/// details | `r2000_read_selected` — Return disassembly or hexdump text for the active UI selection, or the row under the cursor when no selection is active.
    type: abstract
    attrs: {id: r2000_read_selected}

Return disassembly or hexdump text for the active UI selection, or the row under the cursor when no selection is active.

| Argument | Type     | Required | Description                                                                 |
| :------- | :------- | :------: | :-------------------------------------------------------------------------- |
| `view`   | `string` |    No    | The view to return. Default: 'disasm'. Allowed values: `disasm`, `hexdump`. |
///

/// details | `r2000_get_address_details` — Return detailed information about a specific memory address or byte offset: instruction semantics, cross-references, labels, comments, and block type.
    type: abstract
    attrs: {id: r2000_get_address_details}

Return detailed information about a specific memory address or byte offset: instruction semantics, cross-references, labels, comments, and block type. Provide 'address' (with optional 'region_id') or 'offset'.

| Argument    | Type      | Required | Description                                                                                         |
| :---------- | :-------- | :------: | :-------------------------------------------------------------------------------------------------- |
| `address`   | `integer` |    No    | The memory address to inspect (decimal).                                                            |
| `offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data to disambiguate overlays or inspect non-addressable bytes. |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses.          |
///

/// details | `r2000_get_symbols` — Return defined labels (user, system, auto, and derived symbolic offsets) and their addresses.
    type: abstract
    attrs: {id: r2000_get_symbols}

Return defined labels (user, system, auto, and derived symbolic offsets) and their addresses. Without arguments, this tool returns all symbols. Optional filters narrow results by 'names', 'name', 'start_address', 'end_address', 'start_offset', 'end_offset', 'region_id', and 'kind'. Active filters combine with logical AND.

| Argument        | Type      | Required | Description                                                                                                                                                                                                                                                                          |
| :-------------- | :-------- | :------: | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `end_address`   | `integer` |    No    | Optional upper bound (inclusive) of the address range to filter by (decimal).                                                                                                                                                                                                        |
| `end_offset`    | `integer` |    No    | Optional upper bound (inclusive) 0-based byte offset in raw_data.                                                                                                                                                                                                                    |
| `kind`          | `string`  |    No    | Optional filter to return only symbols of a given kind. 'user' = user-defined labels, 'system' = predefined system labels (e.g. KERNAL, hardware registers), 'auto' = auto-generated labels (e.g. s_C000), 'derived' = global address symbolic offset expressions (e.g. zp_ptr + 1). |
| `name`          | `string`  |    No    | Optional substring filter matching label names (or expression text and base label name for derived symbolic offsets). Case-sensitive.                                                                                                                                                |
| `names`         | `array`   |    No    | Optional list of label names to look up. Case-sensitive.                                                                                                                                                                                                                             |
| `region_id`     | `integer` |    No    | Optional address region ID (>= 1) to restrict results to a region or disambiguate address ranges.                                                                                                                                                                                    |
| `start_address` | `integer` |    No    | Optional lower bound (inclusive) of the address range to filter by (decimal).                                                                                                                                                                                                        |
| `start_offset`  | `integer` |    No    | Optional lower bound (inclusive) 0-based byte offset in raw_data.                                                                                                                                                                                                                    |
///

/// details | `r2000_get_comments` — Return user-defined comments and their addresses with optional filters (including 'offset', 'region_id', 'start_offset', and 'end_offset').
    type: abstract
    attrs: {id: r2000_get_comments}

Return user-defined comments and their addresses with optional filters (including 'offset', 'region_id', 'start_offset', and 'end_offset').

| Argument        | Type      | Required | Description                                                                              |
| :-------------- | :-------- | :------: | :--------------------------------------------------------------------------------------- |
| `addresses`     | `array`   |    No    | Optional list of memory addresses to query comments for (decimal).                       |
| `end_address`   | `integer` |    No    | Optional upper bound (inclusive) of the address range to filter by (decimal).            |
| `end_offset`    | `integer` |    No    | Optional upper bound (inclusive) 0-based byte offset in raw_data.                        |
| `offset`        | `integer` |    No    | Optional 0-based byte offset in raw_data to query comments for.                          |
| `region_id`     | `integer` |    No    | Optional address region ID (>= 1) to filter comments or disambiguate overlaid addresses. |
| `start_address` | `integer` |    No    | Optional lower bound (inclusive) of the address range to filter by (decimal).            |
| `start_offset`  | `integer` |    No    | Optional lower bound (inclusive) 0-based byte offset in raw_data.                        |
| `type`          | `string`  |    No    | Optional filter for comment type ('line' or 'side').                                     |
///

/// details | `r2000_get_cross_references` — Return a list of addresses that reference the given address or byte offset (for example, JSR, JMP, or load/store instructions).
    type: abstract
    attrs: {id: r2000_get_cross_references}

Return a list of addresses that reference the given address or byte offset (for example, JSR, JMP, or load/store instructions). Provide 'address' (with optional 'region_id') or 'offset'.

| Argument    | Type      | Required | Description                                                                                |
| :---------- | :-------- | :------: | :----------------------------------------------------------------------------------------- |
| `address`   | `integer` |    No    | The target address to find references to (decimal).                                        |
| `offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data to disambiguate overlays.                         |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses. |
///

### Disassembly & Editing

| Tool                                                        | Summary                                                                                                                                                                   |
| :---------------------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| [`r2000_disassemble`](#r2000_disassemble)                   | Run recursive flow disassembly starting at a specified address or byte offset.                                                                                            |
| [`r2000_decode_basic`](#r2000_decode_basic)                 | Decode a tokenized Commodore BASIC program (V2.0/V3.5/V4.0/V7.0) natively.                                                                                                |
| [`r2000_set_data_type`](#r2000_set_data_type)               | Set the block data type for a memory region (bytes, words, addresses, text, split tables, or external file; for executable code, prefer r2000_disassemble).               |
| [`r2000_set_label_name`](#r2000_set_label_name)             | Set or delete a user-defined label (or global symbolic offset expression such as 'zp_ptr + 1') at a specific MOS 6502 memory address or byte offset.                      |
| [`r2000_set_comment`](#r2000_set_comment)                   | Set or delete a comment at a specific address or byte offset.                                                                                                             |
| [`r2000_set_immediate_format`](#r2000_set_immediate_format) | Set the operand format for an immediate instruction at a specific address or byte offset.                                                                                 |
| [`r2000_set_symbolic_offset`](#r2000_set_symbolic_offset)   | Format an operand, address table (including Lo/Hi, Hi/Lo, or contiguous RTS target-1 tables), or target address as a symbolic offset (e.g. 'zp_ptr + 1', 'sub_C100 - 1'). |
| [`r2000_add_scope`](#r2000_add_scope)                       | Add a lexical scope that covers the specified memory range within a single address space.                                                                                 |
| [`r2000_update_scope`](#r2000_update_scope)                 | Resize, move, relabel, or update scoped zero-page variable aliases on an existing lexical scope within its current address space.                                         |
| [`r2000_remove_scope`](#r2000_remove_scope)                 | Remove the lexical scope containing the specified address or byte offset.                                                                                                 |
| [`r2000_toggle_splitter`](#r2000_toggle_splitter)           | Toggle a block splitter at a specific address or byte offset.                                                                                                             |

/// details | `r2000_disassemble` — Run recursive flow disassembly starting at a specified address or byte offset.
    type: abstract
    attrs: {id: r2000_disassemble}

Run recursive flow disassembly starting at a specified address or byte offset. Provide 'address' (with optional 'region_id') or 'offset'.

| Argument    | Type      | Required | Description                                                           |
| :---------- | :-------- | :------: | :-------------------------------------------------------------------- |
| `address`   | `integer` |    No    | Start address to disassemble (decimal).                               |
| `offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data to disambiguate overlays.    |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses. |
///

/// details | `r2000_decode_basic` — Decode a tokenized Commodore BASIC program (V2.0/V3.5/V4.0/V7.0) natively.
    type: abstract
    attrs: {id: r2000_decode_basic}

Decode a tokenized Commodore BASIC program (V2.0/V3.5/V4.0/V7.0) natively. Formats next-line pointers as Address, line numbers as Word, tokenized bodies as Byte, attaches detokenized BASIC statements as side comments, and flow-disassembles unmarked in-binary SYS entry points.

| Argument     | Type                | Required | Description                                                                                                                              |
| :----------- | :------------------ | :------: | :--------------------------------------------------------------------------------------------------------------------------------------- |
| `address`    | `integer \| string` |    No    | Optional start address of the BASIC program (decimal or hex string). Defaults to byte offset 0 when neither address nor offset is given. |
| `end_offset` | `integer`           |    No    | Optional inclusive 0-based end byte offset limit in raw_data.                                                                            |
| `offset`     | `integer`           |    No    | Optional 0-based start byte offset in raw_data. Defaults to offset 0 when neither address nor offset is given.                           |
| `region_id`  | `integer`           |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses or start at a region's first byte.                                  |
///

/// details | `r2000_set_data_type` — Set the block data type for a memory region (bytes, words, addresses, text, split tables, or external file; for executable code, prefer r2000_disassemble).
    type: abstract
    attrs: {id: r2000_set_data_type}

Set the block data type for a memory region (bytes, words, addresses, text, split tables, or external file; for executable code, prefer r2000_disassemble). Use 'address', 'lo_hi_address', or 'hi_lo_address' for pointer and jump tables—including RTS (target - 1) dispatch tables paired with r2000_set_symbolic_offset (offset: -1, scope: 'operand'). Reserve 'word', 'lo_hi_word', and 'hi_lo_word' for non-pointer numeric 16-bit values. Provide 'start_address'/'end_address' (with optional 'region_id') or 'start_offset'/'end_offset'.

| Argument        | Type      | Required | Description                                                                                                                                                                                                                                                                                                                    |
| :-------------- | :-------- | :------: | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `data_type`     | `string`  |   Yes    | Data type classification: 'address', 'lo_hi_address', or 'hi_lo_address' for 16-bit pointer or RTS (target - 1) tables (enables cross-references and r2000_set_symbolic_offset); 'word', 'lo_hi_word', or 'hi_lo_word' for numeric 16-bit constants; 'byte', 'petscii', 'screencode', 'external_file', 'undefined', or 'code'. |
| `end_address`   | `integer` |    No    | End of the memory region (inclusive), decimal.                                                                                                                                                                                                                                                                                 |
| `end_offset`    | `integer` |    No    | Optional inclusive end 0-based byte offset in raw_data.                                                                                                                                                                                                                                                                        |
| `region_id`     | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses.                                                                                                                                                                                                                                                          |
| `start_address` | `integer` |    No    | Start of the memory region (inclusive), decimal.                                                                                                                                                                                                                                                                               |
| `start_offset`  | `integer` |    No    | Optional inclusive start 0-based byte offset in raw_data.                                                                                                                                                                                                                                                                      |
///

/// details | `r2000_set_label_name` — Set or delete a user-defined label (or global symbolic offset expression such as 'zp_ptr + 1') at a specific MOS 6502 memory address or byte offset.
    type: abstract
    attrs: {id: r2000_set_label_name}

Set or delete a user-defined label (or global symbolic offset expression such as 'zp_ptr + 1') at a specific MOS 6502 memory address or byte offset. Use this tool to name subroutines, variables, jump targets, or pointer/struct fields. Provide 'address' (with optional 'region_id') or 'offset'.

| Argument    | Type      | Required | Description                                                                                                                                 |
| :---------- | :-------- | :------: | :------------------------------------------------------------------------------------------------------------------------------------------ |
| `address`   | `integer` |    No    | The memory address where the label should be set (decimal, e.g. 4096 for $1000).                                                            |
| `name`      | `string`  |   Yes    | Label name (e.g. 'init_screen'), symbolic offset expression (e.g. 'zp_ptr + 1'), or '' to delete an existing user label or symbolic offset. |
| `offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data to disambiguate overlays.                                                                          |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses.                                                  |
///

/// details | `r2000_set_comment` — Set or delete a comment at a specific address or byte offset.
    type: abstract
    attrs: {id: r2000_set_comment}

Set or delete a comment at a specific address or byte offset. 'line' comments appear on their own line before the instruction (multi-line supported). 'side' comments appear inline on the instruction line. Pass an empty string (or omit 'comment') to delete an existing comment. Provide 'address' (with optional 'region_id') or 'offset'.

| Argument    | Type      | Required | Description                                                                                                  |
| :---------- | :-------- | :------: | :----------------------------------------------------------------------------------------------------------- |
| `address`   | `integer` |    No    | The memory address for the comment (decimal, e.g. 4096 for $1000).                                           |
| `comment`   | `string`  |    No    | Comment text (omit the leading comment prefix character), or an empty string to delete the existing comment. |
| `offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data to disambiguate overlays or comment non-addressable bytes.          |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses.                   |
| `type`      | `string`  |   Yes    | 'line' = comment on its own line before the instruction. 'side' = inline comment on the same line.           |
///

/// details | `r2000_set_immediate_format` — Set the operand format for an immediate instruction at a specific address or byte offset.
    type: abstract
    attrs: {id: r2000_set_immediate_format}

Set the operand format for an immediate instruction at a specific address or byte offset. Supports hexadecimal, decimal, binary, and low/high byte references to a 16-bit address (with optional signed symbolic byte displacement). Provide 'address' (with optional 'region_id') or 'file_offset'.

| Argument         | Type      | Required | Description                                                                                                                                            |
| :--------------- | :-------- | :------: | :----------------------------------------------------------------------------------------------------------------------------------------------------- |
| `address`        | `integer` |    No    | The address of the instruction (decimal).                                                                                                              |
| `file_offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data for the instruction (leaves 'offset' free for signed byte displacement).                                      |
| `format`         | `string`  |   Yes    | hex=$00, decimal=0, binary=%00000000, low_byte=#<p_ADDRESS, high_byte=#>p_ADDRESS.                                                                     |
| `offset`         | `integer` |    No    | Optional signed byte displacement (such as -1 for #<(sub_C100 - 1)). Accepts a base or effective target_address and checks the immediate operand byte. |
| `radix`          | `string`  |    No    | Offset radix when offset is non-zero ('decimal' -> '- 1', 'hex' -> '- $1'). Default: 'decimal'.                                                        |
| `region_id`      | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid instructions.                                                                               |
| `target_address` | `integer` |    No    | The 16-bit target address decimal (e.g. 60000 for $EA31). Required when format is 'low_byte' or 'high_byte'.                                           |
///

/// details | `r2000_set_symbolic_offset` — Format an operand, address table (including Lo/Hi, Hi/Lo, or contiguous RTS target-1 tables), or target address as a symbolic offset (e.g. 'zp_ptr + 1', 'sub_C100 - 1').
    type: abstract
    attrs: {id: r2000_set_symbolic_offset}

Format an operand, address table (including Lo/Hi, Hi/Lo, or contiguous RTS target-1 tables), or target address as a symbolic offset (e.g. 'zp_ptr + 1', 'sub_C100 - 1'). For RTS dispatch tables, first set data_type to 'address', 'lo_hi_address', or 'hi_lo_address' (never 'word', 'lo_hi_word', or 'hi_lo_word'), then apply offset: -1 with scope: 'operand'. Pass 'address'/'file_offset' for one site or address, or pass 'start_address'/'end_address' (or 'start_offset'/'end_offset') for a table or struct range. Pass optional 'region_id' to disambiguate overlays. Set the offset with 'expression' ('zp_ptr + 1' or '' to clear), 'base' (name or address), or 'offset' (signed integer, 0 to clear).

| Argument        | Type                | Required | Description                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| :-------------- | :------------------ | :------: | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `address`       | `integer`           |    No    | Single instruction, table entry, or target memory address (decimal).                                                                                                                                                                                                                                                                                                                                                                                                           |
| `base`          | `string \| integer` |    No    | Base symbol name (e.g. 'zp_ptr', 'SCREEN_RAM') or base address (e.g. 251 or '$00FB'). Automatically calculates offset = effective_address - base.                                                                                                                                                                                                                                                                                                                              |
| `end_address`   | `integer`           |    No    | End address (inclusive, decimal) when applying to an address table or struct range.                                                                                                                                                                                                                                                                                                                                                                                            |
| `end_offset`    | `integer`           |    No    | Optional inclusive end byte offset in raw_data for a table or struct range.                                                                                                                                                                                                                                                                                                                                                                                                    |
| `expression`    | `string`            |    No    | Symbolic expression such as 'zp_ptr + 1', 'sub_C100 - 1', 'SCREEN_RAM + $28', or '' to clear.                                                                                                                                                                                                                                                                                                                                                                                  |
| `file_offset`   | `integer`           |    No    | Optional 0-based byte offset in raw_data for a single site (leaves 'offset' free for signed byte displacement).                                                                                                                                                                                                                                                                                                                                                                |
| `offset`        | `integer`           |    No    | Signed byte displacement from base (e.g. -1 for RTS dispatch tables or 1-based indexed loops, +1 for pointer high byte, 0 to clear). Automatically calculates base = effective_address - offset.                                                                                                                                                                                                                                                                               |
| `radix`         | `string`            |    No    | Offset radix ('decimal' -> '+ 40', 'hex' -> '+ $28'). Default: 'decimal'.                                                                                                                                                                                                                                                                                                                                                                                                      |
| `region_id`     | `integer`           |    No    | Optional address region ID (>= 1) to disambiguate overlaid or isolated external addresses.                                                                                                                                                                                                                                                                                                                                                                                     |
| `scope`         | `string`            |    No    | 'operand' sets a per-site offset on the instruction or address table ('address', 'lo_hi_address', 'hi_lo_address') at address/range. 'address' sets a global offset on the target address across all references (or across a byte/word struct range). Default 'auto' uses 'operand' on instructions or address tables, and 'address' when no operand or address table exists (such as 'byte', 'word', or 'lo_hi_word' blocks). Pass explicit 'operand' for address/RTS tables. |
| `start_address` | `integer`           |    No    | Start address (inclusive, decimal) when applying to an address table or struct range.                                                                                                                                                                                                                                                                                                                                                                                          |
| `start_offset`  | `integer`           |    No    | Optional inclusive start byte offset in raw_data for a table or struct range.                                                                                                                                                                                                                                                                                                                                                                                                  |
///

/// details | `r2000_add_scope` — Add a lexical scope that covers the specified memory range within a single address space.
    type: abstract
    attrs: {id: r2000_add_scope}

Add a lexical scope that covers the specified memory range within a single address space. Use this tool to isolate local labels and optional scoped zero-page variable aliases inside a subroutine. Nested scopes are not supported. Provide 'start_address'/'end_address' (with optional 'region_id') or 'start_offset'/'end_offset'.

| Argument        | Type      | Required | Description                                                                                         |
| :-------------- | :-------- | :------: | :-------------------------------------------------------------------------------------------------- |
| `end_address`   | `integer` |    No    | End address of the scope (inclusive), decimal.                                                      |
| `end_offset`    | `integer` |    No    | Optional inclusive end 0-based byte offset in raw_data.                                             |
| `region_id`     | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses.                               |
| `start_address` | `integer` |    No    | Start address of the scope (inclusive), decimal.                                                    |
| `start_offset`  | `integer` |    No    | Optional inclusive start 0-based byte offset in raw_data.                                           |
| `variables`     | `object`  |    No    | Optional map of zero-page addresses ($00-$FF, e.g. '$FB' or '0xFB') to scoped variable alias names. |
///

/// details | `r2000_update_scope` — Resize, move, relabel, or update scoped zero-page variable aliases on an existing lexical scope within its current address space.
    type: abstract
    attrs: {id: r2000_update_scope}

Resize, move, relabel, or update scoped zero-page variable aliases on an existing lexical scope within its current address space. Identify the scope with any 'address' (plus optional 'region_id') or 'offset' inside it.

| Argument        | Type                | Required | Description                                                                                                                                                    |
| :-------------- | :------------------ | :------: | :------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `address`       | `integer`           |    No    | Any 6502 address inside the existing scope (decimal).                                                                                                          |
| `end_address`   | `integer \| string` |    No    | Optional new inclusive end address in the same address space (decimal or hex string).                                                                          |
| `end_offset`    | `integer`           |    No    | Optional new inclusive 0-based end byte offset in raw_data.                                                                                                    |
| `label`         | `string \| null`    |    No    | Optional global label for the scope start. Omit to keep existing labels; pass '' or null to clear.                                                             |
| `offset`        | `integer`           |    No    | Optional 0-based byte offset inside the existing scope.                                                                                                        |
| `region_id`     | `integer`           |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses.                                                                                          |
| `start_address` | `integer \| string` |    No    | Optional new inclusive start address in the same address space (decimal or hex string).                                                                        |
| `start_offset`  | `integer`           |    No    | Optional new inclusive 0-based start byte offset in raw_data.                                                                                                  |
| `variables`     | `object \| null`    |    No    | Optional map of zero-page addresses ($00-$FF, e.g. '$FB' or '0xFB') to scoped variable alias names. Omit to keep existing variables; pass {} or null to clear. |
///

/// details | `r2000_remove_scope` — Remove the lexical scope containing the specified address or byte offset.
    type: abstract
    attrs: {id: r2000_remove_scope}

Remove the lexical scope containing the specified address or byte offset. Preserves any existing label at the scope start.

| Argument    | Type      | Required | Description                                                           |
| :---------- | :-------- | :------: | :-------------------------------------------------------------------- |
| `address`   | `integer` |    No    | Any 6502 address inside the scope to remove (decimal).                |
| `offset`    | `integer` |    No    | Optional 0-based byte offset inside the scope to remove.              |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses. |
///

/// details | `r2000_toggle_splitter` — Toggle a block splitter at a specific address or byte offset.
    type: abstract
    attrs: {id: r2000_toggle_splitter}

Toggle a block splitter at a specific address or byte offset. Splitters prevent the disassembler from merging adjacent blocks of the same type. Provide 'address' (with optional 'region_id') or 'offset'.

| Argument    | Type      | Required | Description                                                           |
| :---------- | :-------- | :------: | :-------------------------------------------------------------------- |
| `address`   | `integer` |    No    | The memory address where the splitter should be toggled (decimal).    |
| `offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data to disambiguate overlays.    |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses. |
///

### Enums

| Tool                                                      | Summary                                                                                                          |
| :-------------------------------------------------------- | :--------------------------------------------------------------------------------------------------------------- |
| [`r2000_list_enums`](#r2000_list_enums)                   | List all available enums (project, global, and built-in) with effective precedence (project > global > builtin). |
| [`r2000_create_project_enum`](#r2000_create_project_enum) | Create a new project-specific enum definition in the project state.                                              |
| [`r2000_update_project_enum`](#r2000_update_project_enum) | Update or rename an existing project-specific enum.                                                              |
| [`r2000_delete_project_enum`](#r2000_delete_project_enum) | Delete a project-specific enum definition.                                                                       |
| [`r2000_apply_enum_usage`](#r2000_apply_enum_usage)       | Apply or clear an enum usage annotation for an immediate operand at a specific address or byte offset.           |

/// details | `r2000_list_enums` — List all available enums (project, global, and built-in) with effective precedence (project > global > builtin).
    type: abstract
    attrs: {id: r2000_list_enums}

List all available enums (project, global, and built-in) with effective precedence (project > global > builtin). Only enums with source 'project' (mutable: true) can be updated or deleted via MCP.

| Argument | Type     | Required | Description                                                      |
| :------- | :------- | :------: | :--------------------------------------------------------------- |
| `source` | `string` |    No    | Optional source tier filter ('project', 'global', or 'builtin'). |
///

/// details | `r2000_create_project_enum` — Create a new project-specific enum definition in the project state.
    type: abstract
    attrs: {id: r2000_create_project_enum}

Create a new project-specific enum definition in the project state.

| Argument      | Type     | Required | Description                                                                                            |
| :------------ | :------- | :------: | :----------------------------------------------------------------------------------------------------- |
| `description` | `string` |    No    | Optional summary of the enum purpose.                                                                  |
| `name`        | `string` |   Yes    | Unique alphanumeric identifier.                                                                        |
| `variants`    | `object` |   Yes    | Variant map where keys are numeric strings (decimal, hex 0x/$, bin 0b/%) and values are variant names. |
///

/// details | `r2000_update_project_enum` — Update or rename an existing project-specific enum.
    type: abstract
    attrs: {id: r2000_update_project_enum}

Update or rename an existing project-specific enum.

| Argument      | Type     | Required | Description                                   |
| :------------ | :------- | :------: | :-------------------------------------------- |
| `description` | `string` |    No    | Optional updated summary of the enum purpose. |
| `name`        | `string` |   Yes    | Existing name of the enum to update.          |
| `new_name`    | `string` |    No    | Optional new name when renaming the enum.     |
| `variants`    | `object` |    No    | Variant map.                                  |
///

/// details | `r2000_delete_project_enum` — Delete a project-specific enum definition.
    type: abstract
    attrs: {id: r2000_delete_project_enum}

Delete a project-specific enum definition.

| Argument | Type      | Required | Description                                                               |
| :------- | :-------- | :------: | :------------------------------------------------------------------------ |
| `force`  | `boolean` |    No    | When true, forces deletion even if the enum is in use. Defaults to false. |
| `name`   | `string`  |   Yes    | Name of the enum to delete.                                               |
///

/// details | `r2000_apply_enum_usage` — Apply or clear an enum usage annotation for an immediate operand at a specific address or byte offset.
    type: abstract
    attrs: {id: r2000_apply_enum_usage}

Apply or clear an enum usage annotation for an immediate operand at a specific address or byte offset. Provide 'address' (with optional 'region_id') or 'offset'.

| Argument    | Type      | Required | Description                                                              |
| :---------- | :-------- | :------: | :----------------------------------------------------------------------- |
| `address`   | `integer` |    No    | The address of the instruction (decimal).                                |
| `name`      | `string`  |    No    | Name of the enum to apply, or empty string to clear.                     |
| `offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data to disambiguate overlays.       |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid instructions. |
///

### Address Regions

| Tool                                                  | Summary                                                                                                                                                                                   |
| :---------------------------------------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [`r2000_list_regions`](#r2000_list_regions)           | List all configured Address Regions (relocated/pseudo-PC overlays and non-addressable padding spans) with their IDs, byte offsets, physical/runtime origins, labels, and isolation flags. |
| [`r2000_set_region`](#r2000_set_region)               | Create or update an explicit Address Region (relocated/pseudo-PC overlay or non-addressable padding span).                                                                                |
| [`r2000_remove_region`](#r2000_remove_region)         | Remove an explicit Address Region by ID and prune dangling isolated labels, annotations, and pins.                                                                                        |
| [`r2000_set_target_region`](#r2000_set_target_region) | Pin or clear the target address space for an instruction or pointer site whose operand matches an overlaid address.                                                                       |

/// details | `r2000_list_regions` — List all configured Address Regions (relocated/pseudo-PC overlays and non-addressable padding spans) with their IDs, byte offsets, physical/runtime origins, labels, and isolation flags.
    type: abstract
    attrs: {id: r2000_list_regions}

List all configured Address Regions (relocated/pseudo-PC overlays and non-addressable padding spans) with their IDs, byte offsets, physical/runtime origins, labels, and isolation flags.

_No arguments._
///

/// details | `r2000_set_region` — Create or update an explicit Address Region (relocated/pseudo-PC overlay or non-addressable padding span).
    type: abstract
    attrs: {id: r2000_set_region}

Create or update an explicit Address Region (relocated/pseudo-PC overlay or non-addressable padding span). Omit 'region_id' to create a new region; pass 'region_id' to update an existing region.

| Argument           | Type                | Required | Description                                                                                                                                      |
| :----------------- | :------------------ | :------: | :----------------------------------------------------------------------------------------------------------------------------------------------- |
| `disallow_inward`  | `boolean`           |    No    | Prevent references outside this region from resolving into it. Default: false.                                                                   |
| `disallow_outward` | `boolean`           |    No    | Isolate outward references from this region into its own external space. Default: false.                                                         |
| `end_offset`       | `integer`           |    No    | Exclusive 0-based byte offset in raw_data (required when creating; must satisfy start_offset < end_offset <= binary size).                       |
| `kind`             | `string`            |    No    | Region addressing mode. Default: 'relocated' on creation (or preserves existing kind on update). Allowed values: `relocated`, `non_addressable`. |
| `name`             | `string \| null`    |    No    | Optional human-readable region name (pass null or '' on update to clear).                                                                        |
| `pre_label`        | `string \| null`    |    No    | Optional physical storage label emitted outside the pseudo-PC directive (pass null or '' on update to clear).                                    |
| `region_id`        | `integer`           |    No    | Optional existing region ID (>= 1). Omit to create a new region.                                                                                 |
| `runtime_origin`   | `integer \| string` |    No    | 16-bit runtime origin address (decimal or hex string) for 'relocated' regions (required when creating a relocated region).                       |
| `start_offset`     | `integer`           |    No    | Inclusive 0-based byte offset in raw_data (required when creating).                                                                              |
///

/// details | `r2000_remove_region` — Remove an explicit Address Region by ID and prune dangling isolated labels, annotations, and pins.
    type: abstract
    attrs: {id: r2000_remove_region}

Remove an explicit Address Region by ID and prune dangling isolated labels, annotations, and pins.

| Argument    | Type      | Required | Description                                  |
| :---------- | :-------- | :------: | :------------------------------------------- |
| `region_id` | `integer` |   Yes    | Non-zero ID of the address region to remove. |
///

/// details | `r2000_set_target_region` — Pin or clear the target address space for an instruction or pointer site whose operand matches an overlaid address.
    type: abstract
    attrs: {id: r2000_set_target_region}

Pin or clear the target address space for an instruction or pointer site whose operand matches an overlaid address. Provide 'address' (with optional 'region_id') or 'offset' for the referencing site.

| Argument        | Type                        | Required | Description                                                                                                                            |
| :-------------- | :-------------------------- | :------: | :------------------------------------------------------------------------------------------------------------------------------------- |
| `address`       | `integer`                   |    No    | Address of the referencing instruction or pointer site (decimal).                                                                      |
| `offset`        | `integer`                   |    No    | Optional 0-based byte offset in raw_data of the referencing site.                                                                      |
| `region_id`     | `integer`                   |    No    | Optional source region ID (>= 1) when the referencing site itself sits inside an overlay.                                              |
| `target_region` | `integer \| string \| null` |    No    | Destination target space: region ID integer (e.g. 1), 'R1', 'base' for Base Space, or 'clear'/'auto'/null (or omit) to remove the pin. |
///

### Navigation & Search

| Tool                                                            | Summary                                                                                                                                                                  |
| :-------------------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [`r2000_get_disassembly_cursor`](#r2000_get_disassembly_cursor) | Return the memory address (and offset/region when inside an address region) of the current cursor position in the disassembly view.                                      |
| [`r2000_jump_to_address`](#r2000_jump_to_address)               | Move the disassembly cursor to a specific memory address or byte offset, scroll the view to make it visible, and record the previous position in the navigation history. |
| [`r2000_search_disassembly`](#r2000_search_disassembly)         | Search disassembly text for a substring or regular expression.                                                                                                           |
| [`r2000_search_memory`](#r2000_search_memory)                   | Search memory for a byte sequence or text string and return matching addresses, optionally restricted by 'region_id' or starting 'offset'.                               |

/// details | `r2000_get_disassembly_cursor` — Return the memory address (and offset/region when inside an address region) of the current cursor position in the disassembly view.
    type: abstract
    attrs: {id: r2000_get_disassembly_cursor}

Return the memory address (and offset/region when inside an address region) of the current cursor position in the disassembly view.

_No arguments._
///

/// details | `r2000_jump_to_address` — Move the disassembly cursor to a specific memory address or byte offset, scroll the view to make it visible, and record the previous position in the navigation history.
    type: abstract
    attrs: {id: r2000_jump_to_address}

Move the disassembly cursor to a specific memory address or byte offset, scroll the view to make it visible, and record the previous position in the navigation history. Provide 'address' (with optional 'region_id') or 'offset'.

| Argument    | Type      | Required | Description                                                                                             |
| :---------- | :-------- | :------: | :------------------------------------------------------------------------------------------------------ |
| `address`   | `integer` |    No    | The target 6502 address to jump to (decimal).                                                           |
| `offset`    | `integer` |    No    | Optional 0-based byte offset in raw_data to disambiguate overlays or jump into non-addressable regions. |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to disambiguate overlaid addresses.                                   |
///

/// details | `r2000_search_disassembly` — Search disassembly text for a substring or regular expression.
    type: abstract
    attrs: {id: r2000_search_disassembly}

Search disassembly text for a substring or regular expression. Returns matching addresses (plus 'offset' and 'region_id') with label, mnemonic, operand, and comment fields.

| Argument              | Type      | Required | Description                                                                                                       |
| :-------------------- | :-------- | :------: | :---------------------------------------------------------------------------------------------------------------- |
| `max_results`         | `integer` |    No    | Maximum number of matching addresses to return. Defaults to 50.                                                   |
| `query`               | `string`  |   Yes    | The search query. Interpreted as a case-insensitive substring by default, or as a regex when 'use_regex' is true. |
| `region_id`           | `integer` |    No    | Optional address region ID (>= 1) to filter results to lines inside that region.                                  |
| `search_comments`     | `boolean` |    No    | Include side and line comments in the search. Defaults to true.                                                   |
| `search_instructions` | `boolean` |    No    | Include mnemonic and operand text in the search. Defaults to true.                                                |
| `search_labels`       | `boolean` |    No    | Include label names in the search. Defaults to true.                                                              |
| `use_regex`           | `boolean` |    No    | When true, compiles the query as a case-insensitive regular expression. Defaults to false.                        |
///

/// details | `r2000_search_memory` — Search memory for a byte sequence or text string and return matching addresses, optionally restricted by 'region_id' or starting 'offset'.
    type: abstract
    attrs: {id: r2000_search_memory}

Search memory for a byte sequence or text string and return matching addresses, optionally restricted by 'region_id' or starting 'offset'.

| Argument    | Type      | Required | Description                                                                                                                                                                  |
| :---------- | :-------- | :------: | :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `encoding`  | `string`  |    No    | Encoding for the query. 'text' searches both PETSCII and Screencode. 'hex' searches raw byte patterns. Defaults to 'hex' when the query matches hex bytes, otherwise 'text'. |
| `offset`    | `integer` |    No    | Optional starting 0-based byte offset in raw_data.                                                                                                                           |
| `query`     | `string`  |   Yes    | The search query. For hex: space-separated bytes, e.g. 'A9 00'. For text: plain string.                                                                                      |
| `region_id` | `integer` |    No    | Optional address region ID (>= 1) to restrict the search to that region's byte span.                                                                                         |
///

### Session, Batching & Unpacking

| Tool                                          | Summary                                                           |
| :-------------------------------------------- | :---------------------------------------------------------------- |
| [`r2000_batch_execute`](#r2000_batch_execute) | Execute multiple tool calls sequentially in a single request.     |
| [`r2000_unpack_binary`](#r2000_unpack_binary) | Run dynamic 6502 unpacking analysis on the loaded binary payload. |
| [`r2000_save_project`](#r2000_save_project)   | Save the current project state to the active .regen2000proj file. |
| [`r2000_undo`](#r2000_undo)                   | Undo the latest operation.                                        |
| [`r2000_redo`](#r2000_redo)                   | Redo the latest undone operation.                                 |

/// details | `r2000_batch_execute` — Execute multiple tool calls sequentially in a single request.
    type: abstract
    attrs: {id: r2000_batch_execute}

Execute multiple tool calls sequentially in a single request. Use this tool only when you have 5 or more independent operations to run at once.

| Argument | Type    | Required | Description                                                                                                                            |
| :------- | :------ | :------: | :------------------------------------------------------------------------------------------------------------------------------------- |
| `calls`  | `array` |   Yes    | List of tool calls to execute sequentially. Each item is an object with `arguments` (`object`, required), `name` (`string`, required). |
///

/// details | `r2000_unpack_binary` — Run dynamic 6502 unpacking analysis on the loaded binary payload.
    type: abstract
    attrs: {id: r2000_unpack_binary}

Run dynamic 6502 unpacking analysis on the loaded binary payload.

| Argument           | Type                | Required | Description                                                  |
| :----------------- | :------------------ | :------: | :----------------------------------------------------------- |
| `depacker_address` | `integer \| string` |    No    | Optional forced depacker address (hex string or integer).    |
| `entry_point`      | `integer \| string` |    No    | Optional forced entry point address (hex string or integer). |
| `max_instructions` | `integer`           |    No    | Maximum instructions to emulate.                             |
| `return_address`   | `integer \| string` |    No    | Optional forced return address (hex string or integer).      |
///

/// details | `r2000_save_project` — Save the current project state to the active .regen2000proj file.
    type: abstract
    attrs: {id: r2000_save_project}

Save the current project state to the active .regen2000proj file.

_No arguments._
///

/// details | `r2000_undo` — Undo the latest operation.
    type: abstract
    attrs: {id: r2000_undo}

Undo the latest operation.

_No arguments._
///

/// details | `r2000_redo` — Redo the latest undone operation.
    type: abstract
    attrs: {id: r2000_redo}

Redo the latest undone operation.

_No arguments._
///
