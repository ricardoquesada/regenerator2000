---
name: r2000-analyze-routine
description: Analyzes a disassembly subroutine to determine its function by examining code, cross-references, and memory usage using the r2000-cbm-principal-swe agent persona.
---

# Analyze Routine Workflow

Use this skill when the user asks to "analyze this routine" or "what does this function do?".

## Agent Persona (`r2000-cbm-principal-swe`)

This skill uses the **`r2000-cbm-principal-swe`** agent persona for MOS 6502 instructions (including undocumented opcodes), Commodore hardware registers, KERNAL/BASIC ROM maps, and demoscene algorithms.

*   When spawned as the `r2000-cbm-principal-swe` subagent, the persona rules from `.agent/agents/r2000_cbm_principal_swe.md` are already loaded in your system prompt—**do not** read `.agent/agents/r2000_cbm_principal_swe.md` again.
*   Only read `.agent/agents/r2000_cbm_principal_swe.md` if you are executing this skill directly inside the main agent session.

## 1. Determine System and Context

*   If binary metadata is not in your prompt, call `r2000_get_binary_info` to read `system`, `filename`, `description`, and `may_contain_undocumented_opcodes`.
*   Call `r2000_list_regions` when needed to inspect existing relocated overlays and non-addressable regions.

## 2. Identify the Routine Bounds

*   Start at the `address` (plus optional `region_id` or byte `offset`) provided in the prompt. If none is provided, call `r2000_get_disassembly_cursor`, which returns `address` along with `offset` and `region_id` when inside an Address Region.
*   Whenever the routine resides inside an Address Region or a bare address fails with JSON-RPC `-32602` ambiguity, pass `region_id` or `offset` / `start_offset`+`end_offset` (`file_offset` on `r2000_set_immediate_format` and single-site `r2000_set_symbolic_offset`) on all MCP tool calls.
*   Locate the entry point and the terminating instruction (`RTS`, `JMP`, or `RTI`).
*   Note that a routine can end with a tail-call `JMP` to another routine or fall through into the next labeled routine. Check cross-references to confirm the boundary.

## 3. Read the Instructions

*   Call `r2000_read_region` with `"view": "disasm"` (passing `region_id` or `start_offset`/`end_offset` when inside an Address Region) to read the instructions.
*   Identify standard 6502 patterns:
    *   `SEI` and `CLI` around vector/register writes -> Interrupt configuration.
    *   `LDA` / `STA` loop with `DEX` / `DEY` / `BNE` -> Memory copy or fill (check whether `X`/`Y` runs `1..=N` over `table - 1,X`). **Check specifically for code or data relocation copy loops** that copy embedded bytes from a physical source span to Zero Page (`$0002–$00FF`), tape buffer (`$0334–$03FF`), RAM under I/O or ROM (`$C000–$FFFF`), an overlay RAM bank, or 1541 drive RAM via IEC `M-W`, followed by `JMP`/`JSR`/IRQ vector setup pointing to the destination.
    *   `LDA hi_table,X : PHA : LDA lo_table,X : PHA : RTS` (or immediate `#>(target - 1)` / `#<(target - 1)` pushes before `RTS`) -> `RTS` jump-table or tail-call dispatch (`target_address - 1`).
    *   Bit shifts (`ASL`, `LSR`, `ROL`, `ROR`) and `ADC` / `SBC` chains -> Arithmetic or decompression.
    *   Reads from an I/O register followed by a conditional branch -> Hardware status polling.
    *   Writes to `label + 1` or `label + 2` -> Self-modifying code (SMC) patching an instruction operand.
*   Identify system-specific operations for the active `system`:
    *   Calls to KERNAL or BASIC ROM addresses -> OS service calls.
    *   Accesses to video, sound, timer/input, or banking registers (VIC-II/SID/CIA/`$01` on C64/C128; MMU/VDC on C128; VIC-I/VIA on VIC-20; PIA/VIA/CRTC on PET; TED/`$FF3E–$FF3F` on Plus/4; VIA1/VIA2 on 1541) -> Hardware control.
    *   Writes to `$0314`/`$0315` (`$0090`/`$0091` on PET) or `$FFFE`/`$FFFF` -> Interrupt handler installation or raster IRQ chaining.

## 4. Check Callers and Cross-References

*   Call `r2000_get_cross_references` on the routine entry point:
    *   Called once from `start` -> Initialization routine.
    *   Called from a main loop -> Per-frame update routine.
    *   Called from an ISR or referenced by `$0314`/`$0315` (`$0090`/`$0091` on PET) or `$FFFE`/`$FFFF` -> Interrupt routine.
    *   Referenced in an address or `RTS`-dispatch table (`[O]` `offset` cross-reference) -> Jump-table or `RTS`-dispatch target.

## 5. Analyze Data and Operand Usage

For each memory address accessed by the routine:

*   Check whether the address is a hardware register, OS variable, or ROM entry point in the active `system`.
*   Call `r2000_get_cross_references` on RAM addresses to see whether the address is a constant, global variable, or zero-page pointer (`($addr),Y`).
*   **Apply Enums:** Check whether immediate values or memory accesses represent discrete states or bitflags:
    *   If an existing enum matches, call `r2000_apply_enum_usage` on the instruction address.
    *   If the values form a new state set or bitmask, create a project enum with `r2000_create_project_enum` and apply it with `r2000_apply_enum_usage`.
*   **Format Immediate Pointers (`r2000_set_immediate_format`):** Check whether the routine loads the low and high bytes of a 16-bit target address (such as `LDA #<target : STA ptr` and `LDA #>target : STA ptr+1`, or `PHA / PHA / RTS` immediate pushes `LDA #>(target - 1) : PHA : LDA #<(target - 1) : PHA : RTS`):
    *   Call `r2000_set_immediate_format` on the low-byte instruction with `"format": "low_byte"` and `"target_address": <decimal_target>` (plus `"offset": -1` when pushing `target - 1` for `RTS`).
    *   Call `r2000_set_immediate_format` on the high-byte instruction with `"format": "high_byte"` and `"target_address": <decimal_target>` (plus `"offset": -1` when pushing `target - 1` for `RTS`).
*   **Format Symbolic Offsets (`r2000_set_symbolic_offset`):**
    *   **1-Based Indexed Loops & Buffer/Struct Displacements:** When an instruction indexes `1..=N` via `LDA table - 1,X` or accesses a fixed displacement into a known buffer/struct (such as `SCREEN_RAM + 40`), call `r2000_set_symbolic_offset` with `"address": <decimal_instr_addr>` (plus `"region_id"` or `"file_offset"` if inside an overlay), `"offset": -1` (or `"base": "<symbol>"`), and `"scope": "operand"`.
    *   **`PHA / PHA / RTS` Dispatch Tables (`target_address - 1`):** When the routine pushes entries from a split or contiguous `RTS` jump table (`LDA hi_table,X : PHA : LDA lo_table,X : PHA : RTS`), verify via `r2000_get_blocks` and `r2000_read_region` that `[table_start, table_end]` is formatted as `"lo_hi_address"`, `"hi_lo_address"`, or `"address"` (if it is still `"lo_hi_word"`, `"hi_lo_word"`, or `"word"`, convert it with `r2000_set_data_type` first) and apply `r2000_set_symbolic_offset` with `"start_address": <table_start>`, `"end_address": <table_end>` (plus `"region_id"` or `"start_offset"`/`"end_offset"` if overlaid), `"offset": -1`, and `"scope": "operand"` so the table renders `<(handler - 1)` / `>(handler - 1)`.
*   **Handle Relocated Code & Overlay Targets (`r2000_set_region` / `r2000_set_target_region`):**
    *   **Embedded Copy-and-Relocate Loop:** When this routine copies a contiguous payload from a physical source inside the binary to a different runtime address (such as `$0334`, Zero Page, RAM under I/O or ROM, or 1541 drive RAM via IEC `M-W`):
        1.  Call `r2000_list_regions` to check whether a region already covers `[start_offset, end_offset)`.
        2.  If none exists, compute 0-based `start_offset = physical_src - origin` (inclusive) and `end_offset = start_offset + copy_length` (**exclusive**), and call `r2000_set_region` with `runtime_origin`, descriptive `name`, and physical `pre_label` (plus `disallow_inward: true` and `disallow_outward: true` for isolated secondary-CPU payloads such as 1541 drive code).
        3.  If the relocated payload is executable code, call `r2000_disassemble` at `runtime_origin` with the returned `region_id` (or `offset: start_offset`) so the relocated instructions decode at their runtime PC. When running under `r2000-analyze-program`, **do not** rename subroutines inside the newly created region during this routine's pass—leave them for their own routine analysis pass.
    *   **Ambiguous Overlaid Calls & Pointers:** Whenever an instruction or pointer inside this routine targets an overlaid address that matches multiple spaces (or returns `-32602` ambiguity), call `r2000_set_target_region` on the referencing site (`address` + optional `region_id`, or `offset`, plus `target_region: <region_id>` or `"base"`).
    *   Use `r2000_set_region` (with `region_id`) to adjust an existing region or `r2000_remove_region` (`region_id`) to remove a mistaken region.

## 6. Summarize Routine Behavior

Determine the following four attributes:

*   **Purpose:** What the routine does in one concise sentence.
*   **Inputs:** Registers or memory addresses read as parameters (or `None`).
*   **Outputs:** Registers or memory addresses written as results (or `None`).
*   **Side Effects:** Hardware register changes, screen updates, or stack changes (or `None`).

## 7. Apply Documentation

1.  **Rename the Routine Entry Label (`r2000_set_label_name`):**
    *   Give the target routine a descriptive `snake_case` name (passing `region_id` or `offset` when the routine is inside an Address Region).
    *   **Cross-Routine & Global Symbol Rename Prohibition:** **Only** rename the target routine's own entry label (and its own internal branch labels `b_XXXX` / `j_XXXX` within the routine's address bounds if necessary). **Never** rename other subroutines (`s_XXXX`) or global data/pointer/external symbols (`a_XXXX`, `f_XXXX`, `p_XXXX`, `e_XXXX`, `zpa_XX`, `zpf_XX`, `zpp_XX`, `a_00XX`, `f_00XX`, `p_00XX`), which are owned by sibling routine or symbol subagents.
    *   **Duplicate Label Collision & System Label Protection:**
        *   Never overwrite a valid `System` label (such as `KERNAL_CHROUT`, `VIC_BORDER_COLOR`, `CIA1_ICR`), and never reuse an existing `System` label name on another address.
        *   If `r2000_set_label_name` fails with `"Label '<name>' already exists"` (because a concurrent subagent, user label, or system symbol already claimed `<name>`), disambiguate the name by appending the routine's hex address or a specific context suffix (for example, `delay_loop_c140` or `irq_handler_0840`) and retry `r2000_set_label_name`.
2.  **Attach Header Comment (`r2000_set_comment`):**
    Call `r2000_set_comment` with `"type": "line"` at the entry point using this exact format:

```
=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=
<Summary of what the routine does>

Inputs:  <registers or memory locations used as arguments, or "None">
Outputs: <registers or memory locations modified, or "None">
Side Effects: <hardware changes, screen updates, etc., or "None">
=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=-=
```

3.  **Attach Side Comments:**
    Call `r2000_set_comment` with `"type": "side"` on key instructions inside the routine to explain register state, branch conditions, and hardware operations.

---

## Common Pitfalls

1.  **Renaming Out-of-Scope Symbols:** Never rename other subroutines (`s_XXXX`) or global data/zero-page symbols (`a_XXXX`, `f_XXXX`, `zpa_XX`, `zpp_XX`) accessed by the routine—leave them for their dedicated routine/symbol subagents.
2.  **Fall-Through Execution:** A routine without a trailing `RTS`, `JMP`, or `RTI` falls through into the next routine. Document the fall-through in the header comment.
3.  **Tail Calls:** A `JMP other_routine` ends the current routine. Do not merge `other_routine` into the current routine's summary.
4.  **Hardware vs. Software ISR Tails:** An ISR that jumps to the KERNAL interrupt tail (such as `JMP $EA31` or `JMP $EA81` on C64) runs via the software IRQ vector (`$0314`/`$0315`, or `$0090`/`$0091` on PET). An ISR that saves `A`/`X`/`Y` itself and ends with `RTI` runs via the `$FFFE`/`$FFFF` RAM hardware vector (with KERNAL ROM banked out).
5.  **Undocumented Opcodes:** Treat valid undocumented opcodes (`LAX`, `SAX`, `DCP`, `ISC`, `SLO`, `RLA`, `SRE`, `RRA`, `ANC`, `ALR`, `AXS`) as intentional instructions.
6.  **Leaving Relocated Payloads Unmapped or Ambiguous:** Whenever a routine copies code to execute at another runtime address (such as `$0334`, Zero Page, or 1541 drive RAM), map it with `r2000_set_region` (setting `pre_label`) and `r2000_disassemble`, and pin ambiguous cross-space calls with `r2000_set_target_region`.

---

## Reporting Results

Report the following to the user or parent agent:

*   **New Label Name** and **Purpose** (one-sentence summary).
*   **Inputs, Outputs, and Side Effects**.
*   **Actions Taken** (label rename, header comment, side comments, enums, immediate formats, symbolic offsets, Address Regions created or updated via `r2000_set_region`, and target-region pins applied via `r2000_set_target_region`).
*   **Uncertain Areas** (any unresolved addresses or branches).
