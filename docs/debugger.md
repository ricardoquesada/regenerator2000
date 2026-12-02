---
icon: material/bug-outline
description: Connect Regenerator 2000 to VICE over the Binary Monitor Protocol for breakpoints, watchpoints, stepping, and live chip register inspection.
---

# Debugger (VICE Integration)

Connect Regenerator 2000 to [VICE](https://vice-emu.sourceforge.io/) over its Binary Monitor Protocol. You can step instructions, inspect live registers and chips, and toggle breakpoints or watchpoints from the Disassembly View.

---

## Connecting to VICE

!!! warning "Run the Exact Same Binary"

    VICE and Regenerator 2000 must run the **identical binary** so program counter (`PC`) addresses and breakpoints align.

=== "Auto-Connect via CLI"

    Start VICE with `-binarymonitor` (default TCP port `6502`) and pass `--vice` to Regenerator 2000:

    ```bash
    # Terminal 1: Start VICE with binary monitor enabled
    x64 -binarymonitor my_program.prg

    # Terminal 2: Start Regenerator 2000 and auto-connect
    regenerator2000 --vice localhost:6502 my_program.prg
    ```

    If you changed VICE's port with `-binarymonitoraddress`, pass the matching `<HOST:PORT>` to `--vice`.

=== "Connect from the Menu"

    1. Start VICE with `-binarymonitor` (`x64 -binarymonitor my_program.prg`).
    2. In Regenerator 2000, open **Debugger → Connect to VICE...**.
    3. Confirm `localhost:6502` (or your custom host/port) and press ++enter++.
    4. Press ++alt+6++ (or ++ctrl+6++) to open the Debugger pane, then ++tab++ to focus it.

![Debugger View](regenerator2000_debugger_screenshot.png)

---

## Debugger Panel Contents

When connected, the **Disassembly View** highlights `PC` and active breakpoints. The right-hand Debugger pane shows:

**Connection & Live Disassembly**
:   Shows connection state (`RUNNING` / `PAUSED` plus stop reason) and disassembly centered on `PC`. When overlays share a runtime address, `PC` tracking compares active overlays against VICE RAM to pick the matching copy.

**CPU Registers & Stack**
:   Shows `A`, `X`, `Y`, `SP`, and `P` status flags, plus the top 5 entries from the hardware stack (`$0100`–`$01FF`).

**Hardware Registers & Vectors**
:   Shows 6502 vectors (`NMI` `$FFFA`, `RESET` `$FFFC`, `IRQ` `$FFFE`) and platform chips. These cover 6510/8502 `$00`/`$01`, VIC-II, CIA 1 and CIA 2 (C64/C128), VIC-I `$9000–$900F` (VIC-20), and TED `$FF00–$FF3F` (Plus/4).

**Change Highlighting**
:   Highlights any register, memory byte, stack entry, or vector modified on the latest step.

**Breakpoints & Watchpoints**
:   Lists active execution breakpoints and memory read/write watchpoints registered in VICE.

**Memory Dump (64 bytes)**
:   Shows an 8×8 byte hex grid at any address when paused. Focus the Debugger pane, press ++m++, and enter a hex address (such as `0400` or `D000`). The dump refreshes on every step.

![Debugger Only](regenerator2000_debugger_screenshot_only.png){ loading=lazy }

/// caption
Single-column Debugger View (wide terminals lay out Stack and Hardware Registers side-by-side).
///

---

## Keyboard Shortcuts

All controls are also available under the **Debugger** menu (see [Keyboard Shortcuts](keyboard_shortcuts.md#live-debugger-vice)):

| Action | Shortcut |
| :--- | :--- |
| **Toggle Breakpoint** | ++f2++ |
| **Toggle Breakpoint...** *(address)* | ++shift+f2++ |
| **Watchpoint** | ++f6++ |
| **Run to Cursor** | ++f4++ |
| **Memory Dump...** *(focus Debugger pane)* | ++m++ |
| **Step Into** | ++f7++ |
| **Step Over** | ++f8++ |
| **Step Out** | ++shift+f8++ |
| **Run / Pause (Continue)** | ++f9++ |

Select **Debugger → Disconnect from VICE** anytime to detach cleanly.
