//! VICE binary monitor client connection and protocol event handling.

use super::app_event::AppEvent;
use crate::ui::view_disassembly::DisassemblyView;
use crate::ui_state::{ActivePane, RightPane, UIState};
use regenerator2000_core::error::ViceError;
use regenerator2000_core::navigation;
use regenerator2000_core::state::types::System;
use regenerator2000_core::state::{Addr, AppState, Location, VicePcResolution};
use regenerator2000_core::vice::state::{BreakpointKind, ViceBreakpoint};
use regenerator2000_core::vice::{
    self, ViceClient, ViceCommand, ViceConnectionId, ViceEvent, ViceMessage,
};
use std::sync::mpsc::{self, Sender};
use std::thread;

/// Connects to the VICE Binary Monitor at `addr` and attaches the client to `app_state`.
///
/// Starts a background thread to forward [`ViceEvent`] messages to `event_tx`.
///
/// # Errors
///
/// Returns [`ViceError`] if the TCP connection or socket configuration fails.
pub fn connect_vice_client(
    app_state: &mut AppState,
    addr: &str,
    event_tx: &Sender<AppEvent>,
) -> Result<(), ViceError> {
    let (vice_tx, vice_rx) = mpsc::channel();
    let client = ViceClient::connect(addr, vice_tx)?;
    let connection_id = client.connection_id();
    app_state.attach_vice_client(client);
    app_state.system_config.last_vice_address = Some(addr.to_string());
    let _ = app_state.system_config.save();

    let app_tx = event_tx.clone();
    thread::spawn(move || {
        while let Ok(event) = vice_rx.recv() {
            if app_tx
                .send(AppEvent::Vice {
                    connection_id,
                    event,
                })
                .is_err()
            {
                break;
            }
        }
    });
    Ok(())
}

/// Processes a lifecycle or protocol event emitted by a VICE client session.
pub(super) fn handle_vice_event(
    connection_id: ViceConnectionId,
    vice_event: ViceEvent,
    app_state: &mut AppState,
    ui_state: &mut UIState,
) {
    if !app_state.is_active_vice_connection(connection_id) {
        return;
    }
    match vice_event {
        ViceEvent::Connected => {
            app_state.vice_state.connected = true;
            ui_state.right_pane = RightPane::Debugger;
            ui_state.active_pane = ActivePane::Debugger;
            // Sync existing breakpoints from VICE (e.g. set in a previous session)
            if let Some(client) = &app_state.vice_client {
                client.send_checkpoint_list();
            }
            ui_state.set_status_message("Connected to VICE Monitor");
        }
        ViceEvent::Disconnected(reason) => {
            app_state.disconnect_vice();
            ui_state.clear_debugger_state();
            ui_state.set_status_message(format!("Disconnected from VICE: {reason}"));
        }
        ViceEvent::Message(msg) => {
            handle_vice_message(&msg, app_state, ui_state);
        }
    }
}

fn handle_vice_message(msg: &ViceMessage, app_state: &mut AppState, ui_state: &mut UIState) {
    if msg.command == ViceCommand::REGISTERS_GET {
        handle_vice_registers_get(msg, app_state, ui_state);
    } else if msg.command == ViceCommand::MEMORY_GET && msg.error_code == 0 {
        handle_vice_memory_get(msg, app_state, ui_state);
    } else if (msg.command == ViceCommand::CHECKPOINT_SET
        || msg.command == ViceCommand::CHECKPOINT_GET)
        && msg.error_code == 0
    {
        handle_vice_checkpoint(msg, app_state);
    } else if msg.command == ViceCommand::CHECKPOINT_LIST && msg.error_code == 0 {
        // CHECKPOINT_LIST response: just a count (4 bytes).
        // VICE then sends individual CHECKPOINT_GET (0x11) responses for each
        // checkpoint — those are handled above. Clear the list here so the
        // incoming 0x11 responses repopulate it cleanly.
        app_state.vice_state.breakpoints.clear();
    } else if msg.command == ViceCommand::CHECKPOINT_DELETE && msg.error_code == 0 {
        let id = msg.request_id;
        app_state.vice_state.breakpoints.retain(|bp| bp.id != id);
    } else if msg.command == ViceCommand::RESUMED {
        app_state.vice_state.running = true;
        app_state.vice_state.stop_reason = None;
        app_state.vice_state.last_hit_checkpoint_id = None;
        app_state.vice_state.active_pc_offset = None;
        app_state.vice_state.ambiguous_pc_status = None;
        app_state.vice_state.pending_live_memory_request_id = app_state
            .vice_state
            .pending_live_memory_request_id
            .wrapping_add(1)
            .max(1000);
        ui_state.debugger_flash_remaining = 0;
    } else if msg.command == ViceCommand::STOPPED {
        let was_running = app_state.vice_state.running;
        app_state.vice_state.running = false;

        // Start flash countdown for the debugger status line
        ui_state.debugger_flash_remaining = 8;

        if let Some(client) = &app_state.vice_client
            && was_running
        {
            // If we had any pending temporary breakpoints, delete them.
            for id in &app_state.vice_state.temporary_breakpoints {
                client.send_checkpoint_delete(*id);
            }
            app_state.vice_state.temporary_breakpoints.clear();

            // CPU stopped (step complete, step-over complete, or checkpoint hit).
            // Fetch registers so the debugger panel and live view update.
            client.send_registers_get();
        }
    } else if msg.error_code != 0 {
        // Ignore error responses silently (e.g. memory not accessible)
    } else {
        // Silence known commands that need no further handling
        let silent = matches!(
            msg.command,
            ViceCommand::RESUMED | ViceCommand::EXIT_MONITOR
        );
        if !silent {
            ui_state.set_status_message(format!("VICE Msg: {:02x}", msg.command));
        }
    }
}

fn handle_vice_registers_get(msg: &ViceMessage, app_state: &mut AppState, ui_state: &mut UIState) {
    let Some(regs) = vice::parse_registers(&msg.payload) else {
        return;
    };

    app_state.vice_state.a = regs.a;
    app_state.vice_state.x = regs.x;
    app_state.vice_state.y = regs.y;
    app_state.vice_state.sp = regs.sp;
    app_state.vice_state.p = regs.p;

    let Some(pc) = regs.pc else {
        ui_state.set_status_message("VICE Registers: did not find PC".to_string());
        return;
    };

    app_state.vice_state.pc = Some(pc);
    ui_state.set_status_message(format!("VICE PC: ${pc:04X}"));

    // Jump static disassembly cursor + scroll immediately only when PC maps unambiguously to a
    // single file offset (or Base Space). When 2+ non-isolated overlays claim `pc`, defer cursor
    // and active gutter updates until `MEMORY_GET` (`pending_live_memory_request_id`) delivers live RAM bytes.
    let pc_addr = Addr(pc);
    let candidates = app_state
        .address_map
        .vice_pc_candidates(pc_addr, app_state.raw_data.len());
    match candidates.as_slice() {
        [candidate] => {
            app_state.vice_state.active_pc_offset = Some(candidate.offset);
            app_state.vice_state.ambiguous_pc_status = None;
            if let Some(idx) = navigation::resolve_jump_content_line_index_at_location(
                app_state,
                Location::Offset(candidate.offset),
            ) {
                let sub_idx = DisassemblyView::sub_index_for_address(
                    &app_state.disassembly[idx],
                    app_state,
                    pc,
                );
                ui_state.cursor_index = idx;
                ui_state.sub_cursor_index = sub_idx;
                ui_state.scroll_index = idx;
                ui_state.scroll_sub_index = sub_idx;
            }
        }
        _ => {
            app_state.vice_state.active_pc_offset = None;
            app_state.vice_state.ambiguous_pc_status = None;
        }
    }

    // Build a descriptive stop_reason (if not already set by handle_vice_checkpoint
    // via the currently_hit flag in the checkpoint response).
    if app_state.vice_state.stop_reason.is_none() {
        let hit_id = app_state.vice_state.last_hit_checkpoint_id;
        app_state.vice_state.stop_reason = app_state
            .vice_state
            .breakpoints
            .iter()
            .find(|bp| {
                hit_id.is_some_and(|id| bp.id == id)
                    || (bp.kind == BreakpointKind::Exec && bp.address == pc)
            })
            .map(|bp| format_checkpoint_stop_reason(bp.id, bp.address, bp.kind));
    }
    app_state.vice_state.last_hit_checkpoint_id = None;

    // Request live memory around the PC for live disassembly and overlay RAM scoring.
    // Record `pending_live_memory_start` with a fresh request ID so stale `MEMORY_GET` replies from
    // earlier stops cannot mis-index against a new PC or steal focus after RESUMED.
    let before: u16 = 32;
    let after: u16 = 95;
    let mem_start = pc.saturating_sub(before);
    let mem_end = pc.saturating_add(after);
    let req_id = app_state
        .vice_state
        .pending_live_memory_request_id
        .wrapping_add(1)
        .max(1000);
    app_state.vice_state.pending_live_memory_request_id = req_id;
    app_state.vice_state.pending_live_memory_start = mem_start;
    if let Some(client) = &app_state.vice_client {
        client.send_memory_get(mem_start, mem_end, req_id);
        client.send_memory_get(0x0100, 0x01FF, 2);

        if app_state.settings.system == System::C64 || app_state.settings.system == System::C128 {
            client.send_memory_get(0xD000, 0xDFFF, 3);
            client.send_memory_get(0x0000, 0x0001, 4);
        } else if app_state.settings.system == System::Vic20 {
            // VIC-I registers: $9000–$900F
            client.send_memory_get(0x9000, 0x900F, 3);
        } else if app_state.settings.system == System::Plus4 {
            // TED chip registers: $FF00–$FF3F
            client.send_memory_get(0xFF00, 0xFF3F, 3);
        }

        client.send_memory_get(0xFFFA, 0xFFFF, 5);

        if let Some(dump_addr) = app_state.vice_state.dump_address {
            client.send_memory_get(dump_addr, dump_addr.saturating_add(63), 6);
        }
    }
}

fn format_checkpoint_stop_reason(id: u32, address: u16, kind: BreakpointKind) -> String {
    if kind == BreakpointKind::Exec {
        format!("Breakpoint #{id} at ${address:04X}")
    } else {
        format!("Watchpoint #{id} at ${address:04X} [{}]", kind.label())
    }
}

fn handle_vice_memory_get(msg: &ViceMessage, app_state: &mut AppState, ui_state: &mut UIState) {
    let Some(resp) = vice::parse_memory_get(&msg.payload) else {
        return;
    };

    match msg.request_id {
        req_id if req_id == app_state.vice_state.pending_live_memory_request_id => {
            if app_state.vice_state.running {
                return;
            }
            let mem_start = app_state.vice_state.pending_live_memory_start;
            app_state.vice_state.live_memory_start = mem_start;
            // Live disassembly window around PC
            let bytes = resp.bytes;
            if let Some(pc) = app_state.vice_state.pc {
                match app_state.resolve_vice_pc_from_memory(Addr(pc), mem_start, &bytes) {
                    VicePcResolution::Unmapped => {
                        app_state.vice_state.active_pc_offset = None;
                        app_state.vice_state.ambiguous_pc_status = None;
                    }
                    VicePcResolution::Unique(offset) => {
                        let had_ambiguity = app_state
                            .address_map
                            .vice_pc_candidates(Addr(pc), app_state.raw_data.len())
                            .len()
                            > 1;
                        app_state.vice_state.active_pc_offset = Some(offset);
                        app_state.vice_state.ambiguous_pc_status = None;
                        if had_ambiguity
                            && !app_state.vice_state.running
                            && let Some(idx) =
                                navigation::resolve_jump_content_line_index_at_location(
                                    app_state,
                                    Location::Offset(offset),
                                )
                        {
                            let sub_idx = DisassemblyView::sub_index_for_address(
                                &app_state.disassembly[idx],
                                app_state,
                                pc,
                            );
                            ui_state.cursor_index = idx;
                            ui_state.sub_cursor_index = sub_idx;
                            ui_state.scroll_index = idx;
                            ui_state.scroll_sub_index = sub_idx;
                        }
                    }
                    VicePcResolution::Ambiguous { status } => {
                        app_state.vice_state.active_pc_offset = None;
                        ui_state.set_status_message(status.clone());
                        app_state.vice_state.ambiguous_pc_status = Some(status);
                    }
                }
            }
            app_state.vice_state.live_memory = Some(bytes);
        }
        2 => {
            // Stack page response ($0100–$01FF)
            app_state.vice_state.stack_memory = Some(resp.bytes);
        }
        3 => {
            // Hardware I/O register block snapshot ($D000–$DFFF C64/C128, $9000–$900F VIC-20, $FF00–$FF3F Plus/4)
            app_state.vice_state.io_memory = Some(resp.bytes);
        }
        4 => {
            app_state.vice_state.zp00_01 = Some(resp.bytes);
        }
        5 => {
            app_state.vice_state.vectors = Some(resp.bytes);
        }
        6 => {
            app_state.vice_state.dump_memory = Some(resp.bytes);
        }
        _ => {}
    }
}

fn handle_vice_checkpoint(msg: &ViceMessage, app_state: &mut AppState) {
    // CHECKPOINT_SET (0x12) and CHECKPOINT_GET (0x11) both carry the
    // same checkpoint_info body:
    //   CN(4) CH(1) SA(2) EA(2) ST(1) EN(1) OP(1) TM(1) HC(4) IC(4) CE(1) MS(1)
    //
    // VICE uses 0x11 for:
    //   - Individual responses after a CHECKPOINT_LIST request
    //   - CHECKPOINT_SET acknowledgment in some VICE versions
    //   - Unsolicited notification when a checkpoint is hit (currently_hit=1)
    // VICE uses 0x12 for:
    //   - CHECKPOINT_SET acknowledgment in other VICE versions
    // Handling both here makes us robust to all versions.
    let Some(info) = vice::parse_checkpoint_info(&msg.payload) else {
        return;
    };

    let kind = BreakpointKind::from_cpu_op(info.cpu_op);

    // Byte 4 (`currently_hit`) indicates that this checkpoint stopped the CPU.
    // Set `stop_reason` immediately so watchpoints where PC != watched address match.
    if info.currently_hit {
        app_state.vice_state.last_hit_checkpoint_id = Some(info.id);
        app_state.vice_state.stop_reason =
            Some(format_checkpoint_stop_reason(info.id, info.address, kind));
    }

    if info.temporary {
        // Track temporary breakpoints (such as Run To Cursor) so we can delete them on stop.
        if !app_state
            .vice_state
            .temporary_breakpoints
            .contains(&info.id)
        {
            app_state.vice_state.temporary_breakpoints.push(info.id);
        }
    } else {
        // Avoid duplicates when both 0x11 and 0x12 arrive for the same checkpoint.
        if !app_state
            .vice_state
            .breakpoints
            .iter()
            .any(|bp| bp.id == info.id)
        {
            app_state.vice_state.breakpoints.push(ViceBreakpoint {
                id: info.id,
                address: info.address,
                enabled: info.enabled,
                kind,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use regenerator2000_core::state::{
        BlockType, EnumDefinition, Label, LabelKind, LabelType, Location,
    };
    use std::collections::BTreeMap;

    #[test]
    fn vice_registers_get_locates_pc_with_external_labels_and_ignores_external_rom_pc() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0800));
        // $0800: LDA #$01 (2 bytes), $0802: JSR $FFD2 (3 bytes), $0805: RTS (1 byte)
        app_state.raw_data = vec![0xA9, 0x01, 0x20, 0xD2, 0xFF, 0x60];
        app_state.block_types = vec![BlockType::Code; app_state.raw_data.len()];
        app_state.labels.insert(
            Location::external_base(Addr(0xFFD2)),
            vec![Label {
                name: "CHROUT".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::ExternalJump,
            }],
        );
        app_state.settings.all_labels = true;
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        let build_pc_msg = |pc: u16| {
            let mut payload = Vec::new();
            payload.extend_from_slice(&1u16.to_le_bytes());
            payload.extend_from_slice(&[3, 0x03]);
            payload.extend_from_slice(&pc.to_le_bytes());
            ViceMessage {
                command: ViceCommand::REGISTERS_GET,
                error_code: 0,
                request_id: 1,
                payload,
            }
        };

        // 1. In-range PC ($0802) must land on the JSR $FFD2 line despite prepended external labels.
        let expected_idx = app_state
            .line_index_containing_address(Addr(0x0802))
            .expect("JSR instruction at $0802");
        handle_vice_registers_get(&build_pc_msg(0x0802), &mut app_state, &mut ui_state);
        assert_eq!(ui_state.cursor_index, expected_idx);
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].address,
            Addr(0x0802)
        );

        // 2. External ROM PC ($EA31) must not snap the static disassembly cursor to the last line.
        handle_vice_registers_get(&build_pc_msg(0xEA31), &mut app_state, &mut ui_state);
        assert_eq!(ui_state.cursor_index, expected_idx);

        // 3. Origin $0000 collapsed block preceded by enum preamble headers at $0000 must land on
        // the collapsed summary row and never step onto the preamble or past `!is_collapsed`.
        let mut collapsed_zero_state = AppState::new();
        collapsed_zero_state.set_origin(Addr::ZERO);
        // $0000: collapsed NOP, $0001: LDA #Colors.BLACK
        collapsed_zero_state.raw_data = vec![0xEA, 0xA9, 0x00];
        collapsed_zero_state.block_types = vec![BlockType::Code; 3];
        collapsed_zero_state.collapsed_blocks.push((0, 0));
        let mut variants = BTreeMap::new();
        variants.insert(0, "BLACK".to_string());
        collapsed_zero_state.enums.insert(
            "Colors".to_string(),
            EnumDefinition {
                name: "Colors".to_string(),
                description: None,
                variants,
                source_file: None,
            },
        );
        collapsed_zero_state
            .annotations
            .update(Location::Offset(1), |e| {
                e.enum_usage = Some("Colors".to_string());
            });
        collapsed_zero_state.settings.all_labels = true;
        collapsed_zero_state.disassemble();

        let mut collapsed_ui = UIState::new(Theme::default());
        handle_vice_registers_get(
            &build_pc_msg(0x0000),
            &mut collapsed_zero_state,
            &mut collapsed_ui,
        );
        assert!(collapsed_zero_state.disassembly[collapsed_ui.cursor_index].is_collapsed);
        assert_eq!(
            collapsed_zero_state.disassembly[collapsed_ui.cursor_index].address,
            Addr::ZERO
        );
    }

    fn build_regs_pc_msg(pc: u16) -> ViceMessage {
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u16.to_le_bytes());
        payload.extend_from_slice(&[3, 0x03]);
        payload.extend_from_slice(&pc.to_le_bytes());
        ViceMessage {
            command: ViceCommand::REGISTERS_GET,
            error_code: 0,
            request_id: 1,
            payload,
        }
    }

    fn build_mem_get_msg(request_id: u32, bytes: &[u8]) -> ViceMessage {
        let mut payload = Vec::new();
        payload.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
        payload.extend_from_slice(bytes);
        ViceMessage {
            command: ViceCommand::MEMORY_GET,
            error_code: 0,
            request_id,
            payload,
        }
    }

    #[test]
    fn test_vice_unambiguous_pc_jumps_immediately() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0801), vec![0xEA; 0x30])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 0x30];
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        handle_vice_registers_get(&build_regs_pc_msg(0x0820), &mut app_state, &mut ui_state);

        assert_eq!(app_state.vice_state.active_pc_offset, Some(0x001F));
        assert_eq!(app_state.vice_state.ambiguous_pc_status, None);
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].file_offset,
            Some(0x001F)
        );
    }

    #[test]
    fn test_vice_1541_disallow_outward_excluded_from_pc_candidates() {
        use regenerator2000_core::state::{AddressRegion, RegionId, RegionKind};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0801), vec![0xEA; 0x20])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 0x20];
        // R1 ($0500, C64 main RAM overlay) and R3 ($0500, 1541 code with disallow_outward = true).
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0x04,
                file_end: 0x0C,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0500),
                },
                name: Some("c64_overlay".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("R1")
            .apply(&mut app_state);
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(3),
                file_start: 0x10,
                file_end: 0x18,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0500),
                },
                name: Some("drive_1541".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: true,
            })
            .expect("R3")
            .apply(&mut app_state);
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        handle_vice_registers_get(&build_regs_pc_msg(0x0500), &mut app_state, &mut ui_state);

        // R3 (`disallow_outward`) is excluded -> R1 matches immediately without disambiguation.
        assert_eq!(app_state.vice_state.active_pc_offset, Some(0x04));
        assert_eq!(app_state.vice_state.ambiguous_pc_status, None);
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].file_offset,
            Some(0x04)
        );
    }

    #[test]
    fn test_vice_ambiguous_pc_defers_until_memory_get_and_scores_ram() {
        use crate::ui::view_disassembly::render::render_disassembly;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::layout::Rect;
        use regenerator2000_core::state::{AddressRegion, RegionId, RegionKind};

        let mut app_state = AppState::new();
        let mut raw = vec![0xEA; 0x30];
        // R1 [0x08..0x18): A9 11 8D 20 D0 ...
        raw[0x08..0x10].copy_from_slice(&[0xA9, 0x11, 0x8D, 0x20, 0xD0, 0xEA, 0xEA, 0x60]);
        // R2 [0x18..0x28): A9 22 8D 21 D0 ...
        raw[0x18..0x20].copy_from_slice(&[0xA9, 0x22, 0x8D, 0x21, 0xD0, 0xEA, 0xEA, 0x60]);
        app_state
            .load_binary(Addr(0x0801), raw)
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 0x30];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 0x08,
                file_end: 0x18,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("ovl_r1".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("R1")
            .apply(&mut app_state);
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(2),
                file_start: 0x18,
                file_end: 0x28,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: Some("ovl_r2".to_string()),
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("R2")
            .apply(&mut app_state);
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.cursor_index = app_state
            .line_index_containing_offset(0)
            .expect("initial base line");

        // Step 1: REGISTERS_GET at PC = $0334 (stale R1 live_memory still present) must NOT jump early.
        app_state.vice_state.connected = true;
        app_state.vice_state.running = false;
        app_state.vice_state.live_memory_start = 0x0314;
        let mut stale_ram = vec![0x00u8; 64];
        stale_ram[32..48].copy_from_slice(&app_state.raw_data[0x08..0x18]);
        app_state.vice_state.live_memory = Some(stale_ram);

        handle_vice_registers_get(&build_regs_pc_msg(0x0334), &mut app_state, &mut ui_state);
        assert_eq!(app_state.vice_state.active_pc_offset, None);
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].file_offset,
            Some(0),
            "cursor must not jump prematurely on REGISTERS_GET while overlay is ambiguous"
        );

        // Step 2: matching `MEMORY_GET` with R2 bytes at $0334 resolves to R2 (`0x18`).
        let mut r2_ram = vec![0x00u8; 64];
        r2_ram[32..48].copy_from_slice(&app_state.raw_data[0x18..0x28]);
        let req_id = app_state.vice_state.pending_live_memory_request_id;
        handle_vice_memory_get(
            &build_mem_get_msg(req_id, &r2_ram),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(app_state.vice_state.active_pc_offset, Some(0x18));
        assert_eq!(app_state.vice_state.ambiguous_pc_status, None);
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].file_offset,
            Some(0x18)
        );
        assert_eq!(
            app_state.disassembly[ui_state.cursor_index].region_id,
            Some(RegionId(2))
        );

        // Verify `>` active PC gutter renders ONLY on R2's `$0334` line, never on R1's.
        let mut terminal =
            Terminal::new(TestBackend::new(110, 60)).expect("create 110x60 terminal");
        ui_state.scroll_index = 0;
        terminal
            .draw(|f| render_disassembly(f, Rect::new(0, 0, 110, 60), &app_state, &mut ui_state))
            .expect("draw disassembly with active R2 PC");
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (1..59)
            .map(|y| {
                (1..109)
                    .map(|x| buf.cell((x, y)).map_or("", |c| c.symbol()))
                    .collect::<String>()
            })
            .collect();
        let r1_row = rows
            .iter()
            .find(|row| {
                row.starts_with("║ ")
                    && row.contains("$0334")
                    && row.contains("lda")
                    && row.contains("#$11")
            })
            .unwrap_or_else(|| panic!("R1 $0334 row missing in:\n{}", rows.join("\n")));
        let r2_row = rows
            .iter()
            .find(|row| {
                row.starts_with("║ ")
                    && row.contains("$0334")
                    && row.contains("lda")
                    && row.contains("#$22")
            })
            .unwrap_or_else(|| panic!("R2 $0334 row missing in:\n{}", rows.join("\n")));
        assert!(
            !r1_row.contains("  >  "),
            "R1 must NOT show active PC gutter: '{r1_row}'"
        );
        assert!(
            r2_row.contains("  >  "),
            "R2 MUST show active PC gutter: '{r2_row}'"
        );
    }

    #[test]
    fn test_vice_ambiguous_pc_mismatch_fallback_status() {
        use crate::ui::view_debugger::DebuggerView;
        use crate::ui::view_disassembly::render::render_disassembly;
        use crate::ui::widget::Widget;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::layout::Rect;
        use regenerator2000_core::state::{AddressRegion, RegionId, RegionKind};

        let mut app_state = AppState::new();
        let mut raw = vec![0xEA; 0x30];
        raw[0x08..0x10].copy_from_slice(&[0xA9, 0x11, 0x8D, 0x20, 0xD0, 0xEA, 0xEA, 0x60]);
        raw[0x18..0x20].copy_from_slice(&[0xA9, 0x22, 0x8D, 0x21, 0xD0, 0xEA, 0xEA, 0x60]);
        app_state
            .load_binary(Addr(0x0801), raw)
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 0x30];
        for (id, start, end) in [(1, 0x08, 0x18), (2, 0x18, 0x28)] {
            app_state
                .create_add_region_command(AddressRegion {
                    id: RegionId(id),
                    file_start: start,
                    file_end: end,
                    kind: RegionKind::Relocated {
                        runtime_origin: Addr(0x0334),
                    },
                    name: None,
                    pre_label: None,
                    disallow_inward: false,
                    disallow_outward: false,
                })
                .expect("add overlay")
                .apply(&mut app_state);
        }
        app_state.disassemble();
        app_state.vice_state.connected = true;
        app_state.vice_state.running = false;

        let mut ui_state = UIState::new(Theme::default());
        handle_vice_registers_get(&build_regs_pc_msg(0x0334), &mut app_state, &mut ui_state);

        // Zeroed RAM matches neither R1 nor R2.
        let zeros = vec![0x00u8; 64];
        let req_id = app_state.vice_state.pending_live_memory_request_id;
        handle_vice_memory_get(
            &build_mem_get_msg(req_id, &zeros),
            &mut app_state,
            &mut ui_state,
        );

        assert_eq!(app_state.vice_state.active_pc_offset, None);
        assert_eq!(
            app_state.vice_state.ambiguous_pc_status.as_deref(),
            Some("Ambiguous PC ($0334: R1 / R2)")
        );

        // DebuggerView displays `"Ambiguous PC ($0334: R1 / R2)"`.
        let mut dbg_term = Terminal::new(TestBackend::new(100, 30)).expect("create 100x30");
        dbg_term
            .draw(|f| DebuggerView.render(f, Rect::new(0, 0, 100, 30), &app_state, &mut ui_state))
            .expect("draw DebuggerView");
        let dbg_text: String = dbg_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            dbg_text.contains("Ambiguous PC ($0334: R1 / R2)"),
            "Expected DebuggerView ambiguous PC status, got:\n{dbg_text}"
        );

        // Neither R1 nor R2 falsely displays the active `>` PC marker.
        let mut dis_term = Terminal::new(TestBackend::new(110, 40)).expect("create 110x40");
        dis_term
            .draw(|f| render_disassembly(f, Rect::new(0, 0, 110, 40), &app_state, &mut ui_state))
            .expect("draw disassembly");
        let buf = dis_term.backend().buffer();
        let rows: Vec<String> = (1..39)
            .map(|y| {
                (1..109)
                    .map(|x| buf.cell((x, y)).map_or("", |c| c.symbol()))
                    .collect::<String>()
            })
            .collect();
        let overlay_rows: Vec<&String> = rows
            .iter()
            .filter(|row| row.starts_with("║ ") && row.contains("$0334") && row.contains("lda"))
            .collect();
        assert_eq!(
            overlay_rows.len(),
            2,
            "expected 2 overlay $0334 rows in:\n{}",
            rows.join("\n")
        );
        for row in overlay_rows {
            assert!(
                !row.contains("  >  "),
                "Ambiguous mismatch must NOT render '>' gutter: '{row}'"
            );
        }
    }

    #[test]
    fn test_vice_memory_get_ignores_stale_req_id_and_running_responses() {
        use regenerator2000_core::state::{AddressRegion, RegionId, RegionKind};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        app_state.block_types = vec![BlockType::Code; 16];
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0800),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1 overlay @ $0800")
            .apply(&mut app_state);
        app_state.disassemble();
        app_state.vice_state.connected = true;
        app_state.vice_state.running = false;

        let mut ui_state = UIState::new(Theme::default());
        handle_vice_registers_get(&build_regs_pc_msg(0x0804), &mut app_state, &mut ui_state);
        let req_id = app_state.vice_state.pending_live_memory_request_id;
        let mem = vec![0xEAu8; 64];

        // 1. Stale request_id is ignored.
        handle_vice_memory_get(
            &build_mem_get_msg(req_id - 1, &mem),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(app_state.vice_state.active_pc_offset, None);
        assert!(app_state.vice_state.live_memory.is_none());

        // 2. RESUMED bumps pending_live_memory_request_id and marks running = true; both old and new req_id ignored.
        let resumed_msg = ViceMessage {
            command: ViceCommand::RESUMED,
            error_code: 0,
            request_id: 0,
            payload: vec![],
        };
        handle_vice_message(&resumed_msg, &mut app_state, &mut ui_state);
        assert!(app_state.vice_state.running);
        assert_ne!(app_state.vice_state.pending_live_memory_request_id, req_id);

        handle_vice_memory_get(
            &build_mem_get_msg(req_id, &mem),
            &mut app_state,
            &mut ui_state,
        );
        handle_vice_memory_get(
            &build_mem_get_msg(app_state.vice_state.pending_live_memory_request_id, &mem),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(app_state.vice_state.active_pc_offset, None);
        assert!(app_state.vice_state.live_memory.is_none());
    }
}
