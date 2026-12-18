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
    2. Open **Debugger → Connect to VICE...**. The dialog pre-fills your last address (or `localhost:6502`). Press `Ctrl+U` to clear or click outside to cancel.
    3. Confirm the host/port and press ++enter++. Regenerator 2000 imports active checkpoints and opens the Debugger pane (toggle with ++alt+6++ / ++ctrl+6++).

    While connected, the top menu bar shows a `VICE: RUN` or `VICE: PAUSED` badge.

![Debugger View](regenerator2000_debugger_screenshot.png)

---

## Debugger Panel Contents

When connected, the **Disassembly View** highlights `PC` and active breakpoints. The right-hand Debugger pane shows:

**Connection & Live Disassembly**
:   Shows connection state (`RUNNING` / `PAUSED`, flashes on stop) and disassembly around `PC`. For shared overlay addresses, `PC` tracking matches active overlays against VICE RAM. Ties or misses show `Ambiguous PC` and hide `>`. Non-addressable and isolated regions skip host `PC` tracking and block `F2` / `F4`.

**CPU Registers & Stack**
:   Shows `PC`, `A`, `X`, `Y`, `SP`, and `P` status flags, plus the top 5 entries from the hardware stack (`$0100`–`$01FF`).

**Hardware Registers & Vectors**
:   Shows 6502 vectors (`NMI` `$FFFA`, `RESET` `$FFFC`, `IRQ` `$FFFE`) and platform chips when pane width exceeds 50 columns. Covers 6510/8502 `$00`/`$01`, VIC-II, CIA 1/2 (C64/C128), VIC-I (VIC-20), and TED (Plus/4).

**Change Highlighting**
:   Highlights any register, memory byte, stack entry, or vector modified on the latest step.

**Breakpoints & Watchpoints**
:   Lists active VICE breakpoints and watchpoints. ++shift+f2++ and ++f6++ pre-fill the cursor address, strip `$`/`0x`, support `Ctrl+U`, and remove an existing entry on ++enter++. In Watchpoint, press `Tab` (or click the mode row) to cycle `[W]`, `[R]`, and `[RW]`.

**Memory Dump (64 bytes)**
:   Shows an 8×8 hex grid when paused and pane width exceeds 50 columns. Focus Debugger, press ++m++, and enter a hex address. Updates on every step.

![Debugger Only](regenerator2000_debugger_screenshot_only.png){ loading=lazy }

/// caption
Debugger pane showing live PC disassembly, 64-byte memory dump, registers, stack, vectors, and hardware chips (narrow panes use one column).
///

---

## Keyboard Shortcuts

All controls are also available under the **Debugger** menu (see [Keyboard Shortcuts](keyboard_shortcuts.md#live-debugger-vice)):

| Action                                     | Shortcut     |
| :----------------------------------------- | :----------- |
| **Toggle Breakpoint**                      | ++f2++       |
| **Toggle Breakpoint...** *(address)*       | ++shift+f2++ |
| **Watchpoint**                             | ++f6++       |
| **Run to Cursor**                          | ++f4++       |
| **Memory Dump...** *(focus Debugger pane)* | ++m++        |
| **Step Instruction**                       | ++f7++       |
| **Step Over**                              | ++f8++       |
| **Step Out**                               | ++shift+f8++ |
| **Continue** *(resume when paused)*        | ++f9++       |

Select **Debugger → Disconnect from VICE** anytime to detach cleanly.
