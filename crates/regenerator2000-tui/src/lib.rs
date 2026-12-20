//! # regenerator2000-tui
//!
//! Terminal User Interface for [Regenerator 2000](https://github.com/ricardoquesada/regenerator2000),
//! built with [ratatui](https://github.com/ratatui-org/ratatui) and crossterm.
//!
//! This crate provides:
//!
//! - **[`ui`]** — Widgets and views: disassembly, hex dump, sprites, charset, bitmap, blocks, debugger, and dialogs.
//! - **[`events`]** — Event loop routing crossterm, MCP, VICE, and tick events.
//! - **[`terminal_graphics`]** — Terminal graphics protocol probing, theme background compositing, and layout helpers.
//! - **[`theme`]** — Color themes (Dracula, Nord, Catppuccin, Gruvbox, Solarized, Monokai, and more).
//! - **[`ui_state`]** — Transient rendering state: cursor positions, scroll offsets, active dialog.
//!
//! All persistent state lives in [`regenerator2000_core::state::AppState`]. This crate
//! manages only the terminal rendering and user interaction layer.

// Stability: deny panic-inducing patterns in production code.
// Tests are exempt so they can keep using .unwrap() / .expect() ergonomically.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

// Re-export core crate namespace at root; keep wildcard re-export crate-internal.
pub use regenerator2000_core;
pub(crate) use regenerator2000_core::*;

pub mod events;
pub mod terminal_graphics;
pub mod theme;
pub mod theme_file;
pub mod ui;
pub mod ui_state;
pub mod utils;

/// End-to-end 3-pillar keyboard shortcut verification suite.
#[cfg(test)]
mod keyboard_shortcuts_tests;
