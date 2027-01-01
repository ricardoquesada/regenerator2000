//! Application event types routed through the TUI event loop.

use crossterm::event::Event;
use regenerator2000_core::exporter::VerifyResult;
use regenerator2000_core::mcp::types::McpRequest;
use regenerator2000_core::vice::{ViceConnectionId, ViceEvent};
use regenerator2000_unpacker::{UnpackError, UnpackResult};

/// Events dispatched through the main application channel to [`super::run_app`].
pub enum AppEvent {
    /// Raw terminal input or resize event from Crossterm.
    Crossterm(Event),
    /// Incoming Model Context Protocol (MCP) request from the HTTP server.
    Mcp(McpRequest),
    /// Fatal error or bind failure reported by the MCP HTTP server thread.
    McpError(String),
    /// User-triggered request to start the MCP HTTP server.
    McpStartRequested,
    /// User-triggered request to stop the running MCP HTTP server.
    McpStopRequested,
    /// Notification that the MCP HTTP server bound and started listening.
    McpServerStarted {
        /// Local TCP port bound by the MCP HTTP listener.
        port: u16,
    },
    /// Notification that the MCP HTTP server has shut down.
    McpServerStopped,
    /// Lifecycle or protocol event from a VICE client session.
    Vice {
        /// Session identifier of the [`ViceClient`](regenerator2000_core::vice::ViceClient) that sent the event.
        connection_id: ViceConnectionId,
        /// Lifecycle or protocol event from VICE.
        event: ViceEvent,
    },
    /// Periodic timer tick used for animations and timed dialog auto-close.
    Tick,
    /// Notification that a newer application version is available.
    UpdateAvailable(String),
    /// Progress update from the background unpacker thread (generation token and instruction count).
    UnpackProgress {
        /// Unpack generation token matching [`UIState::unpack_generation`](crate::ui_state::UIState::unpack_generation).
        generation: u64,
        /// Emulated instruction count reported so far.
        count: u64,
    },
    /// Completion notification from the background unpacker thread.
    UnpackComplete {
        /// Unpack generation token matching [`UIState::unpack_generation`](crate::ui_state::UIState::unpack_generation).
        generation: u64,
        /// Final unpack result or error.
        result: Result<UnpackResult, UnpackError>,
    },
    /// Completion notification from the background roundtrip export verification thread.
    VerifyComplete {
        /// Verification generation token matching [`UIState::verify_generation`](crate::ui_state::UIState::verify_generation).
        generation: u64,
        /// Ordered verification results across all supported cross-assemblers.
        results: Vec<VerifyResult>,
    },
}
