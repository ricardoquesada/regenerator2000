//! Debug domain action handler for the VICE monitor protocol, checkpoints, and step execution.

use super::{ActionContext, CoreError, DomainActionHandler};
use crate::event::{CoreEvent, DialogType};
use crate::state::RegionKind;
use crate::state::actions::AppAction;
use crate::vice::ViceClient;
#[cfg(test)]
use crate::vice::ViceEvent;
use crate::vice::state::BreakpointKind;
use std::sync::mpsc;

/// Handler for live VICE debugging actions.
#[derive(Debug, Default)]
pub struct DebugActionHandler;

impl DebugActionHandler {
    /// Creates a new [`DebugActionHandler`].
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

/// Returns `true` when `cursor_index` points at a `NonAddressable` or `disallow_outward`
/// region (which executes on a foreign CPU such as the 1541 drive rather than the C64 host).
#[must_use]
fn cursor_is_non_host_vice_target(ctx: &ActionContext<'_>) -> bool {
    let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) else {
        return false;
    };
    if ctx.state.is_line_non_addressable(line) {
        return true;
    }
    let region = line
        .file_offset
        .and_then(|off| ctx.state.address_map.region_at_offset(off))
        .or_else(|| {
            line.region_id
                .and_then(|rid| ctx.state.address_map.region_by_id(rid))
        });
    region.is_some_and(|r| r.disallow_outward || r.kind == RegionKind::NonAddressable)
}

/// Toggles an execution breakpoint at `address` on the active VICE connection.
fn handle_toggle_exec_breakpoint(ctx: &mut ActionContext<'_>, address: u16) {
    let Some(client) = &ctx.state.vice_client else {
        ctx.events.push(CoreEvent::StatusMessage(
            "Not connected to VICE".to_string(),
        ));
        return;
    };

    let existing_id = ctx
        .state
        .vice_state
        .breakpoints
        .iter()
        .find(|bp| bp.address == address && bp.kind == BreakpointKind::Exec)
        .map(|bp| bp.id);

    if let Some(id) = existing_id {
        client.send_checkpoint_delete(id);
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Deleting breakpoint #{id} at ${address:04X}"
        )));
    } else {
        client.send_checkpoint_set_exec(address);
        ctx.events.push(CoreEvent::StatusMessage(format!(
            "Creating breakpoint at ${address:04X}"
        )));
    }
    ctx.events.push(CoreEvent::StateChanged);
}

impl DomainActionHandler for DebugActionHandler {
    fn handle_action(
        &self,
        action: &AppAction,
        ctx: &mut ActionContext<'_>,
    ) -> Result<bool, CoreError> {
        match action {
            AppAction::ViceConnect => {
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::ViceConnect));
                ctx.events.push(CoreEvent::StatusMessage(
                    "Enter VICE hostname and port".to_string(),
                ));
                Ok(true)
            }
            AppAction::ViceConnectAddress(addr) => {
                let (tx, rx) = mpsc::channel();
                match ViceClient::connect(addr, tx) {
                    Ok(mut client) => {
                        client.set_event_receiver(rx);
                        client.send_registers_get();
                        client.send_checkpoint_list();
                        ctx.state.attach_vice_client(client);
                        ctx.events.push(CoreEvent::StatusMessage(format!(
                            "Connected to VICE at {addr}"
                        )));
                        ctx.events.push(CoreEvent::StateChanged);
                    }
                    Err(err) => {
                        ctx.events.push(CoreEvent::StatusMessage(format!(
                            "Failed to connect to VICE: {err}"
                        )));
                    }
                }
                Ok(true)
            }
            AppAction::ViceDisconnect => {
                ctx.state.disconnect_vice();
                ctx.events.push(CoreEvent::StatusMessage(
                    "Disconnected from VICE".to_string(),
                ));
                ctx.events.push(CoreEvent::StateChanged);
                Ok(true)
            }
            AppAction::ViceStep => {
                if let Some(client) = &ctx.state.vice_client {
                    ctx.state.vice_state.previous = Some(ctx.state.vice_state.snapshot());
                    client.send_advance_instruction();
                    ctx.state.vice_state.running = true;
                } else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Not connected to VICE".to_string(),
                    ));
                }
                Ok(true)
            }
            AppAction::ViceContinue => {
                if let Some(client) = &ctx.state.vice_client {
                    ctx.state.vice_state.previous = Some(ctx.state.vice_state.snapshot());
                    client.send_continue();
                    ctx.state.vice_state.running = true;
                    ctx.events
                        .push(CoreEvent::StatusMessage("VICE: Running...".to_string()));
                } else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Not connected to VICE".to_string(),
                    ));
                }
                Ok(true)
            }
            AppAction::ViceStepOver => {
                if let Some(client) = &ctx.state.vice_client {
                    ctx.state.vice_state.previous = Some(ctx.state.vice_state.snapshot());
                    client.send_step_over();
                    ctx.state.vice_state.running = true;
                } else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Not connected to VICE".to_string(),
                    ));
                }
                Ok(true)
            }
            AppAction::ViceStepOut => {
                if let Some(client) = &ctx.state.vice_client {
                    ctx.state.vice_state.previous = Some(ctx.state.vice_state.snapshot());
                    client.send_execute_until_return();
                    ctx.state.vice_state.running = true;
                } else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Not connected to VICE".to_string(),
                    ));
                }
                Ok(true)
            }
            AppAction::ViceRunToCursor => {
                if let Some(client) = &ctx.state.vice_client {
                    if cursor_is_non_host_vice_target(ctx) {
                        ctx.events.push(CoreEvent::StatusMessage(
                            "Cannot run VICE to cursor in Non-Addressable or outward-isolated region"
                                .to_string(),
                        ));
                    } else if let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) {
                        ctx.state.vice_state.previous = Some(ctx.state.vice_state.snapshot());
                        client.send_checkpoint_set_exec_temp(line.address.0);
                        client.send_continue();
                        ctx.state.vice_state.running = true;
                    }
                } else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Not connected to VICE".to_string(),
                    ));
                }
                Ok(true)
            }
            AppAction::ViceToggleBreakpoint => {
                if ctx.state.vice_client.is_none() {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Not connected to VICE".to_string(),
                    ));
                } else if cursor_is_non_host_vice_target(ctx) {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Cannot toggle VICE breakpoint in Non-Addressable or outward-isolated region"
                            .to_string(),
                    ));
                } else if let Some(line) = ctx.state.disassembly.get(ctx.view.cursor_index) {
                    handle_toggle_exec_breakpoint(ctx, line.address.0);
                }
                Ok(true)
            }
            AppAction::ViceBreakpointDialog => {
                let prefill = (!cursor_is_non_host_vice_target(ctx))
                    .then(|| {
                        ctx.state
                            .disassembly
                            .get(ctx.view.cursor_index)
                            .map(|l| l.address.0)
                    })
                    .flatten();
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::BreakpointAddress(
                        prefill,
                    )));
                Ok(true)
            }
            AppAction::ViceSetBreakpointAt { address } => {
                handle_toggle_exec_breakpoint(ctx, address.0);
                Ok(true)
            }
            AppAction::ViceToggleWatchpoint => {
                let prefill = (!cursor_is_non_host_vice_target(ctx))
                    .then(|| {
                        ctx.state
                            .disassembly
                            .get(ctx.view.cursor_index)
                            .map(|l| l.address.0)
                    })
                    .flatten();
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::WatchpointAddress(
                        prefill,
                    )));
                Ok(true)
            }
            AppAction::ViceMemoryDumpDialog => {
                let prefill = ctx.state.vice_state.dump_address;
                ctx.events
                    .push(CoreEvent::DialogRequested(DialogType::MemoryDumpAddress(
                        prefill,
                    )));
                Ok(true)
            }
            AppAction::ViceSetMemoryDumpAddress { address } => {
                ctx.state.vice_state.dump_address = Some(address.0);
                if let Some(client) = &ctx.state.vice_client
                    && !ctx.state.vice_state.running
                {
                    client.send_memory_get(address.0, address.0.saturating_add(63), 6);
                }
                ctx.events.push(CoreEvent::StatusMessage(format!(
                    "Memory dump set to ${:04X}",
                    address.0
                )));
                ctx.events.push(CoreEvent::StateChanged);
                Ok(true)
            }
            AppAction::ViceSetWatchpoint { address, kind } => {
                let Some(client) = &ctx.state.vice_client else {
                    ctx.events.push(CoreEvent::StatusMessage(
                        "Not connected to VICE".to_string(),
                    ));
                    return Ok(true);
                };

                let existing_id = ctx
                    .state
                    .vice_state
                    .breakpoints
                    .iter()
                    .find(|bp| bp.address == address.0 && bp.kind != BreakpointKind::Exec)
                    .map(|bp| bp.id);

                if let Some(id) = existing_id {
                    client.send_checkpoint_delete(id);
                    ctx.events.push(CoreEvent::StatusMessage(format!(
                        "Deleting watchpoint #{id} at ${:04X}",
                        address.0
                    )));
                } else {
                    match kind {
                        BreakpointKind::Load => {
                            client.send_checkpoint_set_load(address.0);
                        }
                        BreakpointKind::Store => {
                            client.send_checkpoint_set_store(address.0);
                        }
                        BreakpointKind::LoadStore | BreakpointKind::Exec => {
                            client.send_checkpoint_set_load_store(address.0);
                        }
                    }
                    ctx.events.push(CoreEvent::StatusMessage(format!(
                        "Creating watchpoint at ${:04X}",
                        address.0
                    )));
                }
                ctx.events.push(CoreEvent::StateChanged);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Addr, AppState};
    use crate::vice::state::{BreakpointKind, ViceBreakpoint};
    use crate::view_state::CoreViewState;
    use std::net::TcpListener;
    use std::time::Duration;

    #[test]
    fn test_vice_connect_address_retains_event_receiver() {
        let listener =
            TcpListener::bind("127.0.0.1:0").expect("ephemeral localhost TcpListener should bind");
        let addr_str = listener
            .local_addr()
            .expect("listener local_addr should resolve")
            .to_string();

        let mut state = AppState::new();
        let mut view = CoreViewState::new();
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = DebugActionHandler::new();
        assert!(
            handler
                .handle_action(&AppAction::ViceConnectAddress(addr_str), &mut ctx)
                .expect("ViceConnectAddress action should succeed")
        );
        assert!(ctx.state.vice_state.connected);
        let client = ctx
            .state
            .vice_client
            .as_ref()
            .expect("Expected connected ViceClient");
        let rx = client
            .event_receiver()
            .expect("Expected event_receiver to remain attached");
        let first_event = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("Expected ViceEvent::Connected");
        assert!(matches!(first_event, ViceEvent::Connected));
    }

    #[test]
    fn test_disconnected_breakpoint_and_watchpoint_actions_report_status() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x1000), vec![0xEA])
            .expect("test binary should load");
        let mut view = CoreViewState::new();
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = DebugActionHandler::new();
        handler
            .handle_action(&AppAction::ViceToggleBreakpoint, &mut ctx)
            .expect("ViceToggleBreakpoint action should succeed");
        assert_eq!(
            *ctx.events,
            vec![CoreEvent::StatusMessage(
                "Not connected to VICE".to_string()
            )]
        );

        ctx.events.clear();
        handler
            .handle_action(
                &AppAction::ViceSetBreakpointAt {
                    address: Addr(0x1000),
                },
                &mut ctx,
            )
            .expect("disconnected breakpoint/watchpoint action should succeed");
        assert_eq!(
            *ctx.events,
            vec![CoreEvent::StatusMessage(
                "Not connected to VICE".to_string()
            )]
        );

        ctx.events.clear();
        handler
            .handle_action(
                &AppAction::ViceSetWatchpoint {
                    address: Addr(0x1000),
                    kind: BreakpointKind::Store,
                },
                &mut ctx,
            )
            .expect("disconnected breakpoint/watchpoint action should succeed");
        assert_eq!(
            *ctx.events,
            vec![CoreEvent::StatusMessage(
                "Not connected to VICE".to_string()
            )]
        );
    }

    #[test]
    fn test_vice_disconnect_clears_client_and_resets_state() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test TCP listener");
        let address = listener
            .local_addr()
            .expect("read listener local address")
            .to_string();

        let mut state = AppState::new();
        let mut view = CoreViewState::new();
        let mut events = Vec::new();
        let mut ctx = ActionContext {
            state: &mut state,
            view: &mut view,
            events: &mut events,
        };

        let handler = DebugActionHandler::new();
        assert!(
            handler
                .handle_action(&AppAction::ViceConnectAddress(address), &mut ctx)
                .expect("connect action succeeds")
        );
        let _server = listener.accept().expect("accept test connection");

        ctx.state.vice_state.running = true;
        ctx.state.vice_state.pc = Some(0x1000);
        ctx.state.vice_state.live_memory = Some(vec![0xEA, 0x60]);
        ctx.state.vice_state.stop_reason = Some("Breakpoint #1".to_string());
        ctx.state.vice_state.breakpoints.push(ViceBreakpoint {
            id: 1,
            address: 0x1000,
            enabled: true,
            kind: BreakpointKind::Exec,
        });
        ctx.events.clear();

        assert!(
            handler
                .handle_action(&AppAction::ViceDisconnect, &mut ctx)
                .expect("disconnect action succeeds")
        );

        assert!(ctx.state.vice_client.is_none());
        assert!(!ctx.state.is_vice_connected());
        assert!(!ctx.state.vice_state.connected);
        assert!(!ctx.state.vice_state.running);
        assert_eq!(ctx.state.vice_state.pc, None);
        assert!(ctx.state.vice_state.breakpoints.is_empty());
        assert_eq!(ctx.state.vice_state.live_memory, None);
        assert_eq!(ctx.state.vice_state.stop_reason, None);
    }

    #[test]
    fn test_vice_dialogs_suppress_prefill_on_non_host_regions() {
        use crate::state::{Addr, AddressRegion, BlockType, RegionId, RegionKind};

        let mut state = AppState::new();
        state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        state.block_types = vec![BlockType::Code; 16];
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 8,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1 NonAddressable")
            .apply(&mut state);
        state
            .create_add_region_command(AddressRegion {
                id: RegionId(2),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: true,
            })
            .expect("add R2 disallow_outward")
            .apply(&mut state);
        state.disassemble();

        let handler = DebugActionHandler::new();
        for off in [4usize, 8usize] {
            let idx = state
                .line_index_containing_offset(off)
                .expect("region line");
            let mut view = CoreViewState::new();
            view.cursor_index = idx;
            let mut events = Vec::new();
            let mut ctx = ActionContext {
                state: &mut state,
                view: &mut view,
                events: &mut events,
            };
            handler
                .handle_action(&AppAction::ViceBreakpointDialog, &mut ctx)
                .expect("ViceBreakpointDialog");
            handler
                .handle_action(&AppAction::ViceToggleWatchpoint, &mut ctx)
                .expect("ViceToggleWatchpoint");
            assert_eq!(
                events,
                vec![
                    CoreEvent::DialogRequested(DialogType::BreakpointAddress(None)),
                    CoreEvent::DialogRequested(DialogType::WatchpointAddress(None)),
                ],
                "prefill must be None on non-host offset {off}"
            );
        }
    }
}
