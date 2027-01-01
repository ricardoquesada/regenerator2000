//! Modal dialog displaying asynchronous roundtrip assembly verification results across all
//! supported cross-assemblers (`64tass`, `ACME`, `ca65`, and `Kick Assembler`).

use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::{AppAction, UIState};
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use regenerator2000_core::exporter::VerifyResult;
use regenerator2000_core::state::{AppState, Location};
use std::cell::Cell;

/// Strips ANSI escape sequences (CSI/OSC) and non-newline control characters from untrusted
/// external process output while preserving `\n` line breaks.
#[must_use]
fn sanitize_multiline_terminal_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    // Consume CSI sequence until final byte (`0x40..=0x7E`).
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    // Consume OSC sequence until BEL (`\x07`) or ST (`ESC \`).
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {
                    // Single-character ESC sequence.
                    let _ = chars.next();
                }
            }
            continue;
        }
        if ch == '\n' {
            out.push('\n');
        } else if ch == '\t' {
            out.push_str("    ");
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

/// Modal dialog showing per-assembler roundtrip verification status and byte-mismatch details.
#[derive(Default)]
pub struct VerifyExportDialog {
    /// Selected assembler index (`0..results.len()`).
    pub selected_index: usize,
    /// Vertical scroll offset for the selected assembler's diagnostic details.
    pub detail_scroll: u16,
    dialog_area: Cell<Rect>,
    list_area: Cell<Rect>,
    max_detail_scroll: Cell<u16>,
}

impl VerifyExportDialog {
    /// Creates a new [`VerifyExportDialog`] positioned at the first assembler row.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Formats a concise, terminal-safe one-line status summary for `res`.
    #[must_use]
    fn row_summary(res: &VerifyResult) -> String {
        if res.success {
            return format!("Byte-identical ({} bytes)", res.total_bytes);
        }
        if res.is_skipped() {
            return "Not found in PATH (skipped)".to_string();
        }
        let first_line = res.message.lines().next().unwrap_or("Verification failed");
        let sanitized_first = sanitize_multiline_terminal_text(first_line);
        if sanitized_first.contains("load address mismatch")
            || sanitized_first.contains("size mismatch")
        {
            return sanitized_first;
        }
        if let Some(addr) = res.first_mismatch_addr {
            return format!(
                "{} byte(s) differ (first at ${:04X})",
                res.diff_count, addr.0
            );
        }
        if let Some(off) = res.first_mismatch_offset {
            return format!("{} byte(s) differ (first at +${off:04X})", res.diff_count);
        }
        widget::sanitize_terminal_text(&sanitized_first).into_owned()
    }

    /// Returns a jump action to the selected assembler's first mismatching byte, if available
    /// and still within `app_state.raw_data` bounds.
    #[must_use]
    fn jump_to_selected_mismatch(
        &self,
        app_state: &AppState,
        ui_state: &UIState,
    ) -> Option<WidgetResult> {
        let results = ui_state.verify_results.as_deref()?;
        let res = results.get(self.selected_index)?;
        let off = res.first_mismatch_offset?;
        if off >= app_state.raw_data.len() {
            return None;
        }
        Some(WidgetResult::Action(AppAction::JumpToLocation(
            Location::Offset(off),
        )))
    }
}

impl Widget for VerifyExportDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Verify Roundtrip Export ", theme);
        let dialog_area = utils::centered_rect_adaptive(68, 76, 30, 18, area);
        self.dialog_area.set(dialog_area);
        ui_state.active_dialog_area = dialog_area;

        let inner = block.inner(dialog_area);
        f.render_widget(Clear, dialog_area);
        f.render_widget(block, dialog_area);

        let Some(results) = ui_state.verify_results.as_deref() else {
            let layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Min(2),
                    Constraint::Length(1),
                ])
                .split(inner);
            self.list_area.set(Rect::default());
            self.max_detail_scroll.set(0);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "Running cross-assemblers (64tass, ACME, ca65, Kick Assembler)...",
                    Style::default()
                        .fg(theme.highlight_fg)
                        .add_modifier(Modifier::BOLD),
                )))
                .wrap(Wrap { trim: true }),
                layout[1],
            );
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "Esc: Cancel & Close",
                    Style::default().fg(theme.comment),
                ))),
                layout[2],
            );
            return;
        };

        let list_rows = u16::try_from(results.len()).unwrap_or(4).max(1);
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(list_rows),
                Constraint::Length(1),
                Constraint::Min(4),
                Constraint::Length(1),
            ])
            .split(inner);
        self.list_area.set(layout[0]);

        let selected = self.selected_index.min(results.len().saturating_sub(1));
        let row_width = usize::from(layout[0].width);
        let mut lines = Vec::with_capacity(results.len());
        for (idx, res) in results.iter().enumerate() {
            let is_selected = idx == selected;
            let (icon, status_color) = if res.success {
                ("✓", theme.highlight_fg)
            } else if res.is_skipped() {
                ("⊘", theme.comment)
            } else {
                ("✗", theme.error_fg)
            };

            let row_style = if is_selected {
                Style::default()
                    .bg(theme.selection_bg)
                    .fg(theme.selection_fg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.dialog_fg)
            };
            let badge_style = if is_selected {
                row_style
            } else {
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD)
            };
            let asm_name = format!("{:<15}", res.assembler.to_string());
            let mut summary = Self::row_summary(res);
            // Pad selected row so selection highlight spans the full dialog width.
            let used = 3 + asm_name.chars().count() + summary.chars().count();
            if is_selected && used < row_width {
                summary.push_str(&" ".repeat(row_width - used));
            }
            lines.push(Line::from(vec![
                Span::styled(format!(" {icon} "), badge_style),
                Span::styled(asm_name, row_style),
                Span::styled(summary, row_style),
            ]));
        }
        f.render_widget(Paragraph::new(lines), layout[0]);

        // Separator line above details.
        let sep = "─".repeat(usize::from(layout[1].width));
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                sep,
                Style::default().fg(theme.dialog_border),
            ))),
            layout[1],
        );

        // Selected assembler diagnostic detail pane (sanitized against ANSI/control escapes).
        let detail_text = if let Some(res) = results.get(selected) {
            if res.success {
                format!(
                    "{}: assembled output matches all {} bytes and load header.",
                    res.assembler, res.total_bytes
                )
            } else if res.is_skipped() {
                let msg = sanitize_multiline_terminal_text(&res.message);
                format!(
                    "{}: {msg}\nInstall the assembler in PATH (or set KICKASS_JAR for Kick Assembler) to enable verification.",
                    res.assembler
                )
            } else {
                let msg = sanitize_multiline_terminal_text(&res.message);
                format!("{}: {msg}", res.assembler)
            }
        } else {
            String::new()
        };
        let detail_style = results.get(selected).map_or_else(
            || Style::default().fg(theme.dialog_fg),
            |r| {
                if r.success {
                    Style::default().fg(theme.dialog_fg)
                } else if r.is_skipped() {
                    Style::default().fg(theme.comment)
                } else {
                    Style::default().fg(theme.error_fg)
                }
            },
        );
        let detail_width = usize::from(layout[2].width).max(1);
        let wrapped_lines: usize = detail_text
            .lines()
            .map(|l| l.chars().count().div_ceil(detail_width).max(1))
            .sum();
        let max_scroll = u16::try_from(wrapped_lines.saturating_sub(usize::from(layout[2].height)))
            .unwrap_or(u16::MAX);
        self.max_detail_scroll.set(max_scroll);
        let effective_scroll = self.detail_scroll.min(max_scroll);

        f.render_widget(
            Paragraph::new(detail_text)
                .style(detail_style)
                .wrap(Wrap { trim: false })
                .scroll((effective_scroll, 0)),
            layout[2],
        );

        let has_jump = results.get(selected).is_some_and(|r| {
            r.first_mismatch_offset
                .is_some_and(|off| off < app_state.raw_data.len())
        });
        let footer = if has_jump {
            if layout[3].width >= 74 {
                "Up/Down: Select | PgUp/PgDn: Scroll | Enter: Jump to Mismatch | Esc: Close"
            } else {
                "↑/↓: Sel | PgUp/Dn | Enter: Jump | Esc"
            }
        } else if layout[3].width >= 48 {
            "Up/Down: Select | PgUp/PgDn: Scroll | Esc: Close"
        } else {
            "↑/↓: Sel | PgUp/Dn | Esc: Close"
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                footer,
                Style::default().fg(theme.comment),
            ))),
            layout[3],
        );
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let count = ui_state
            .verify_results
            .as_deref()
            .map_or(0, <[VerifyResult]>::len);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                if ui_state.verify_results.is_none() {
                    ui_state.bump_verify_generation();
                }
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if count > 0 && self.selected_index > 0 {
                    self.selected_index -= 1;
                    self.detail_scroll = 0;
                }
                WidgetResult::Handled
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if count > 0 && self.selected_index + 1 < count {
                    self.selected_index += 1;
                    self.detail_scroll = 0;
                }
                WidgetResult::Handled
            }
            KeyCode::PageDown => {
                if count > 0 {
                    let max_scroll = self.max_detail_scroll.get();
                    self.detail_scroll = self.detail_scroll.saturating_add(4).min(max_scroll);
                }
                WidgetResult::Handled
            }
            KeyCode::PageUp => {
                if count > 0 {
                    self.detail_scroll = self.detail_scroll.saturating_sub(4);
                }
                WidgetResult::Handled
            }
            KeyCode::Enter => {
                if let Some(jump) = self.jump_to_selected_mismatch(app_state, ui_state) {
                    jump
                } else {
                    WidgetResult::Handled
                }
            }
            _ => WidgetResult::Handled,
        }
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        _app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }
        let has_results = ui_state.verify_results.is_some();
        match mouse.kind {
            MouseEventKind::ScrollDown => {
                if has_results {
                    let max_scroll = self.max_detail_scroll.get();
                    self.detail_scroll = self.detail_scroll.saturating_add(2).min(max_scroll);
                }
                WidgetResult::Handled
            }
            MouseEventKind::ScrollUp => {
                if has_results {
                    self.detail_scroll = self.detail_scroll.saturating_sub(2);
                }
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    if !has_results {
                        ui_state.bump_verify_generation();
                    }
                    ui_state.set_status_message("Ready");
                    return WidgetResult::Close;
                }
                let list_area = self.list_area.get();
                if widget::rect_contains(list_area, mouse.column, mouse.row)
                    && let Some(results) = ui_state.verify_results.as_deref()
                {
                    let row = usize::from(mouse.row.saturating_sub(list_area.y));
                    if row < results.len() {
                        self.selected_index = row;
                        self.detail_scroll = 0;
                    }
                }
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::scoped_input::test_support::{DialogHarness, render_widget_text};
    use regenerator2000_core::state::{Addr, Assembler};
    use std::sync::atomic::Ordering;

    #[test]
    fn test_verify_export_dialog_pending_results_and_jump_to_mismatch() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x1000), vec![0xEA; 16])
            .expect("load 16-byte binary");
        let mut h = DialogHarness::new(VerifyExportDialog::new(), state);

        // 1. Pending state before background results arrive.
        let pending_text = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(
            pending_text.contains("Running cross-assemblers"),
            "{pending_text}"
        );

        // 2. Populated results with pass, skip, and mismatch.
        h.ui_state.verify_results = Some(vec![
            VerifyResult {
                assembler: Assembler::Tass64,
                success: true,
                skipped: false,
                message: String::new(),
                diff_count: 0,
                total_bytes: 16,
                first_mismatch_offset: None,
                first_mismatch_addr: None,
            },
            VerifyResult {
                assembler: Assembler::Acme,
                success: false,
                skipped: false,
                message: "1 of 16 bytes differ\n    +$0005 ($1005): expected $a9, got $ea"
                    .to_string(),
                diff_count: 1,
                total_bytes: 16,
                first_mismatch_offset: Some(5),
                first_mismatch_addr: Some(Addr(0x1005)),
            },
            VerifyResult {
                assembler: Assembler::Kick,
                success: false,
                skipped: true,
                message: "Kick Assembler not found in PATH (skipped)".to_string(),
                diff_count: 0,
                total_bytes: 16,
                first_mismatch_offset: None,
                first_mismatch_addr: None,
            },
        ]);

        let rendered = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(rendered.contains("Byte-identical (16 bytes)"), "{rendered}");
        assert!(rendered.contains("first at $1005"), "{rendered}");
        assert!(rendered.contains("Not found in PATH"), "{rendered}");

        // Pressing Enter on passing row 0 does nothing.
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);

        // Moving to failing row 1 and pressing Enter jumps to offset 5!
        h.key(KeyCode::Down);
        assert_eq!(h.dialog.selected_index, 1);
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::JumpToLocation(Location::Offset(5)))
        );

        // Esc closes cleanly.
        assert_eq!(h.key(KeyCode::Esc), WidgetResult::Close);
    }

    #[test]
    fn test_verify_export_dialog_sanitizes_ansi_guards_oob_and_cancels_on_pending_esc() {
        let mut state = AppState::new();
        state
            .load_binary(Addr(0x1000), vec![0xEA; 4])
            .expect("load 4-byte binary");
        let mut h = DialogHarness::new(VerifyExportDialog::new(), state);

        // Closing while pending bumps verify_generation and signals cancellation.
        let run = h.ui_state.start_verify_run();
        assert_eq!(h.key(KeyCode::Esc), WidgetResult::Close);
        assert!(run.cancel.load(Ordering::Relaxed));
        assert_ne!(h.ui_state.verify_generation, run.generation);

        // ANSI escape sequences and control characters are stripped; NonAddressable offset
        // formats as `+$XXXX`; out-of-bounds offset refuses to jump.
        h.ui_state.verify_results = Some(vec![
            VerifyResult {
                assembler: Assembler::Tass64,
                success: false,
                skipped: false,
                message: "\x1b[31merror\x1b[0m: \x1b]0;pwn\x07bad\r\x07symbol".to_string(),
                diff_count: 1,
                total_bytes: 4,
                first_mismatch_offset: Some(99), // out of bounds for 4-byte binary!
                first_mismatch_addr: None,
            },
            VerifyResult {
                assembler: Assembler::Acme,
                success: false,
                skipped: false,
                message: "size mismatch: original=4 assembled=2".to_string(),
                diff_count: 2,
                total_bytes: 4,
                first_mismatch_offset: Some(2),
                first_mismatch_addr: None,
            },
        ]);
        let rendered = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(!rendered.contains('\x1b'), "ANSI escapes must be stripped");
        assert!(rendered.contains("error: badsymbol"), "{rendered}");
        assert!(rendered.contains("+$0063"), "{rendered}");
        assert!(
            rendered.contains("size mismatch: original=4 assembled=2"),
            "{rendered}"
        );
        // Out-of-bounds offset 99 must not emit JumpToLocation.
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        // In-bounds NonAddressable offset 2 still jumps by file offset!
        h.key(KeyCode::Down);
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::JumpToLocation(Location::Offset(2)))
        );
    }
}
