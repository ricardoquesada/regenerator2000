//! Single-line hexadecimal and line-number prompt modal dialogs.

use crate::state::actions::AppAction;
use crate::state::{Addr, AppState};
use crate::ui::navigable;
use crate::ui::view_disassembly::DisassemblyView;
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crate::vice::state::{BreakpointKind, ViceBreakpoint};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

/// Operation mode for [`PromptDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptMode {
    /// Prompt for a 16-bit hex address to navigate to.
    JumpToAddress,
    /// Prompt for a 1-based decimal visual line number to jump to.
    JumpToLine,
    /// Prompt for a 16-bit hex load/origin address.
    Origin,
    /// Prompt for a 16-bit hex VICE execution breakpoint address.
    BreakpointAddress,
    /// Prompt for a 16-bit hex VICE memory dump address.
    MemoryDumpAddress,
}

impl PromptMode {
    /// Returns the modal title bar text for this prompt mode.
    #[must_use]
    pub fn dialog_title(self) -> &'static str {
        match self {
            Self::JumpToAddress => " Jump To Address (Hex) ",
            Self::JumpToLine => " Jump To Line ",
            Self::Origin => " Change Origin (Hex) ",
            Self::BreakpointAddress => " Breakpoint ",
            Self::MemoryDumpAddress => " Memory Dump Address ",
        }
    }

    /// Returns `true` when input accepts hexadecimal digits (up to 4 chars).
    #[must_use]
    pub fn is_hex(self) -> bool {
        !matches!(self, Self::JumpToLine)
    }

    /// Returns `true` when the input line renders a leading `$` prefix.
    #[must_use]
    fn has_dollar_prefix(self) -> bool {
        self.is_hex()
    }

    /// Returns the maximum number of input characters accepted in this mode.
    #[must_use]
    fn max_input_len(self) -> usize {
        if self.is_hex() { 4 } else { 10 }
    }
}

/// Minimum height (in terminal rows, including borders) for [`PromptDialog`].
const PROMPT_MIN_HEIGHT: u16 = 4;

/// Unified single-line hex/number input dialog for address jumps, line jumps,
/// origin changes, and VICE debugger breakpoint/memory-dump address prompts.
pub struct PromptDialog {
    pub mode: PromptMode,
    pub input: String,
}

impl PromptDialog {
    /// Creates a prompt dialog for jumping to a hex address.
    #[must_use]
    pub fn new_jump_to_address() -> Self {
        Self {
            mode: PromptMode::JumpToAddress,
            input: String::new(),
        }
    }

    /// Creates a prompt dialog for jumping to a decimal visual line number.
    #[must_use]
    pub fn new_jump_to_line() -> Self {
        Self {
            mode: PromptMode::JumpToLine,
            input: String::new(),
        }
    }

    /// Creates a prompt dialog for changing the document origin address.
    #[must_use]
    pub fn new_origin(current_origin: Addr) -> Self {
        Self {
            mode: PromptMode::Origin,
            input: format!("{:04X}", current_origin.0),
        }
    }

    /// Creates a prompt dialog for toggling a VICE execution breakpoint at an address.
    #[must_use]
    pub fn new_breakpoint_address(prefill: Option<u16>) -> Self {
        Self {
            mode: PromptMode::BreakpointAddress,
            input: prefill.map(|a| format!("{a:04X}")).unwrap_or_default(),
        }
    }

    /// Creates a prompt dialog for setting the VICE debugger memory dump address.
    #[must_use]
    pub fn new_memory_dump_address(prefill: Option<u16>) -> Self {
        Self {
            mode: PromptMode::MemoryDumpAddress,
            input: prefill.map(|a| format!("{a:04X}")).unwrap_or_default(),
        }
    }

    fn existing_breakpoint<'a>(input: &str, app_state: &'a AppState) -> Option<&'a ViceBreakpoint> {
        u16::from_str_radix(input, 16).ok().and_then(|addr| {
            app_state
                .vice_state
                .breakpoints
                .iter()
                .find(|bp| bp.address == addr && bp.kind == BreakpointKind::Exec)
        })
    }

    fn submit(&self, app_state: &mut AppState, ui_state: &mut UIState) -> WidgetResult {
        match self.mode {
            PromptMode::JumpToAddress => {
                if let Ok(target_addr) = u16::from_str_radix(&self.input, 16) {
                    WidgetResult::Action(AppAction::NavigateToAddress(Addr(target_addr)))
                } else {
                    if !self.input.is_empty() {
                        ui_state.set_status_message("Invalid Hex Address");
                    }
                    WidgetResult::Close
                }
            }
            PromptMode::JumpToLine => {
                if let Ok(line_num) = self.input.parse::<usize>() {
                    if let Some(target_idx) =
                        DisassemblyView::index_for_visual_line(app_state, line_num)
                    {
                        let target_addr = app_state.disassembly[target_idx]
                            .external_label_address
                            .unwrap_or(app_state.disassembly[target_idx].address);
                        navigable::jump_to_disassembly_at_line_idx(
                            ui_state,
                            Some(target_idx),
                            target_addr,
                        );
                        ui_state.set_status_message(format!("Jumped to line {line_num}"));
                    } else {
                        ui_state.set_status_message(format!("Line {line_num} out of range"));
                    }
                } else if !self.input.is_empty() {
                    ui_state.set_status_message("Invalid Line Number");
                }
                WidgetResult::Close
            }
            PromptMode::Origin => {
                if let Ok(new_origin) = u16::from_str_radix(&self.input, 16) {
                    let size = app_state.raw_data.len();
                    if (new_origin as usize) + size <= 0x10000 {
                        WidgetResult::Action(AppAction::ApplyOrigin(Addr(new_origin)))
                    } else {
                        ui_state.set_status_message("Error: Origin + Size exceeds $FFFF");
                        WidgetResult::Handled
                    }
                } else {
                    ui_state.set_status_message("Invalid Hex Address");
                    WidgetResult::Handled
                }
            }
            PromptMode::BreakpointAddress => {
                if let Ok(addr) = u16::from_str_radix(&self.input, 16) {
                    WidgetResult::Action(AppAction::ViceSetBreakpointAt {
                        address: Addr(addr),
                    })
                } else if self.input.is_empty() {
                    WidgetResult::Close
                } else {
                    ui_state.set_status_message("Invalid hex address");
                    WidgetResult::Handled
                }
            }
            PromptMode::MemoryDumpAddress => {
                if let Ok(addr) = u16::from_str_radix(&self.input, 16) {
                    WidgetResult::Action(AppAction::ViceSetMemoryDumpAddress {
                        address: Addr(addr),
                    })
                } else if self.input.is_empty() {
                    WidgetResult::Close
                } else {
                    ui_state.set_status_message("Invalid hex address");
                    WidgetResult::Handled
                }
            }
        }
    }
}

impl Widget for PromptDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(self.mode.dialog_title(), theme);

        let percent_x = if self.mode == PromptMode::Origin {
            40
        } else {
            30
        };
        let area = utils::centered_rect_adaptive(percent_x, 48, 0, PROMPT_MIN_HEIGHT, area);
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);

        let dim = Style::default().fg(theme.comment);
        let value_style = Style::default()
            .fg(theme.highlight_fg)
            .add_modifier(Modifier::BOLD);

        let input_line = if self.mode.has_dollar_prefix() {
            Line::from(vec![
                Span::styled("$", dim),
                Span::styled(self.input.clone(), value_style),
            ])
        } else {
            Line::from(Span::styled(self.input.clone(), value_style))
        };

        let mut lines = vec![input_line];
        if self.mode == PromptMode::BreakpointAddress {
            // Color::Red is intentionally kept for the breakpoint indicator (semantic alert color).
            let warn = Style::default().fg(Color::Red).add_modifier(Modifier::BOLD);
            let status_line = match Self::existing_breakpoint(&self.input, app_state) {
                Some(bp) => Line::from(vec![
                    Span::styled("● ", warn),
                    Span::styled(
                        format!("${:04X} — Enter removes breakpoint", bp.address),
                        dim,
                    ),
                ]),
                None => Line::from(Span::styled("Enter sets breakpoint  |  Ctrl+U: Clear", dim)),
            };
            lines.push(status_line);
        } else {
            lines.push(Line::from(Span::styled(
                "Enter: OK  |  Esc: Cancel  |  Ctrl+U: Clear",
                dim,
            )));
        }

        let para = Paragraph::new(lines).block(block);
        f.render_widget(para, area);

        if area.width > 2 && area.height > 1 {
            let prefix_len = u16::from(self.mode.has_dollar_prefix());
            let cursor_x = (area.x + 1 + prefix_len + self.input.chars().count() as u16)
                .min(area.right().saturating_sub(2));
            f.set_cursor_position((cursor_x, area.y + 1));
        }
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Enter => self.submit(app_state, ui_state),
            KeyCode::Backspace => {
                self.input.pop();
                WidgetResult::Handled
            }
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                self.input.clear();
                WidgetResult::Handled
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if self.mode.is_hex() {
                    widget::push_filtered_hex_char(&mut self.input, c, self.mode.max_input_len());
                } else if self.input.len() < self.mode.max_input_len() && c.is_ascii_digit() {
                    self.input.push(c);
                }
                WidgetResult::Handled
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
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && ui_state.active_dialog_area.width > 0
            && !widget::rect_contains(ui_state.active_dialog_area, mouse.column, mouse.row)
        {
            ui_state.set_status_message("Ready");
            return WidgetResult::Close;
        }
        WidgetResult::Handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::BlockType;
    use crate::theme::Theme;
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;

    #[test]
    fn test_jump_to_line_updates_cursor_and_history() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x1000));
        app_state.raw_data = vec![0xEA; 10];
        app_state.block_types = vec![BlockType::Code; 10];
        app_state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.cursor_index = 0;

        let mut dialog = PromptDialog::new_jump_to_line();
        dialog.input = "3".to_string();

        let res = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Close);
        assert_eq!(ui_state.cursor_index, 2);
        assert_eq!(ui_state.scroll_index, 2);
        assert_eq!(ui_state.navigation_history.len(), 1);
        assert_eq!(ui_state.status_message.as_deref(), Some("Jumped to line 3"));
    }

    #[test]
    fn test_hex_prompt_modes_filter_and_submit() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x0801));
        app_state.raw_data = vec![0xEA; 16];
        let mut ui_state = UIState::new(Theme::default());

        let mut jump_dialog = PromptDialog::new_jump_to_address();
        for ch in ['c', '0', '0', '0', 'f'] {
            jump_dialog.handle_input(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(jump_dialog.input, "C000");
        assert_eq!(
            jump_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Action(AppAction::NavigateToAddress(Addr(0xC000)))
        );

        let mut origin_dialog = PromptDialog::new_origin(Addr(0x0801));
        assert_eq!(origin_dialog.input, "0801");
        origin_dialog.input = "FFFF".to_string();
        assert_eq!(
            origin_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Handled
        );
        assert_eq!(
            ui_state.status_message.as_deref(),
            Some("Error: Origin + Size exceeds $FFFF")
        );
    }

    #[test]
    fn test_prompt_dialog_ignores_ctrl_chords_strips_prefixes_and_handles_mouse() {
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());
        let mut dialog = PromptDialog::new_origin(Addr(0x0801));

        // Origin renders with leading '$'.
        let backend = TestBackend::new(80, 10);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing Origin PromptDialog should succeed");
        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(
            rendered.contains("$0801"),
            "Origin prompt must render with leading '$' prefix: {rendered}"
        );
        assert!(
            rendered.contains("Ctrl+U: Clear"),
            "Prompt footer must show Ctrl+U clear hint: {rendered}"
        );

        // Ctrl+A must NOT append 'A'; Ctrl+U clears pre-filled origin.
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.input, "0801", "Ctrl+A must not append hex digit 'A'");

        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.input, "", "Ctrl+U must clear the prompt input");

        // Pasting "$C000" or "0x1234" strips the prefix cleanly.
        for ch in ['$', 'c', '0', '0', '0'] {
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(dialog.input, "C000", "leading '$' prefix must be stripped");

        dialog.input.clear();
        for ch in ['0', 'x', '1', '2', '3', '4'] {
            dialog.handle_input(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &mut app_state,
                &mut ui_state,
            );
        }
        assert_eq!(dialog.input, "1234", "leading '0x' prefix must be stripped");

        // Left-click outside closes the dialog.
        assert_eq!(
            dialog.handle_mouse(
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: 0,
                    row: 0,
                    modifiers: KeyModifiers::NONE,
                },
                &mut app_state,
                &mut ui_state,
            ),
            WidgetResult::Close
        );
    }
}
