//! Shared Ratatui widget trait and dialog frame helpers for TUI panes and modals.

use crate::state::AppState;
use crate::state::actions::AppAction;
use crate::theme::Theme;
use crate::ui_state::UIState;
use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use std::borrow::Cow;
use std::env;
use std::path::Path;
use std::time::{Duration, Instant};

const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(400);

/// Last single click recorded by [`ClickTracker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrackedClick<T> {
    target: T,
    clicked_at: Instant,
}

/// Tracks consecutive left clicks on the same target to detect double-clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClickTracker<T> {
    last: Option<TrackedClick<T>>,
}

impl<T> Default for ClickTracker<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ClickTracker<T> {
    /// Creates an empty [`ClickTracker`].
    #[must_use]
    pub const fn new() -> Self {
        Self { last: None }
    }

    /// Clears any pending first-click timestamp.
    pub fn clear(&mut self) {
        self.last = None;
    }
}

impl<T: Copy + PartialEq> ClickTracker<T> {
    /// Records a click on `target` and returns `true` if it forms a double-click.
    ///
    /// Clears any recorded click when a double-click completes so a third click
    /// starts a fresh sequence.
    #[must_use]
    pub fn register(&mut self, target: T) -> bool {
        if let Some(prev) = self.last
            && prev.target == target
            && prev.clicked_at.elapsed() <= DOUBLE_CLICK_WINDOW
        {
            self.last = None;
            return true;
        }
        self.last = Some(TrackedClick {
            target,
            clicked_at: Instant::now(),
        });
        false
    }
}

/// Outcome returned by widget key and mouse event handlers.
#[derive(Debug, PartialEq)]
pub enum WidgetResult {
    /// Event was not consumed by this widget and should bubble to outer handlers.
    Ignored,
    /// Event was consumed internally without closing the dialog or dispatching an action.
    Handled,
    /// Modal dialog requested to close and promote any queued dialog.
    Close,
    /// Widget produced an [`AppAction`] to be executed by the application loop.
    Action(AppAction),
}

/// Interactive Ratatui pane or modal dialog component.
pub trait Widget {
    /// Renders the widget into `area`.
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState);

    /// Handles a keyboard event directed at this widget.
    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult;

    /// Handles a mouse event directed at this widget.
    fn handle_mouse(
        &mut self,
        _mouse: MouseEvent,
        _app_state: &mut AppState,
        _ui_state: &mut UIState,
    ) -> WidgetResult {
        WidgetResult::Ignored
    }

    /// Called on every [`AppEvent::Tick`](crate::events::AppEvent::Tick).
    ///
    /// Dialogs that auto-close after a timer should override this and return
    /// [`WidgetResult::Close`] when their timer expires. The default implementation is a no-op.
    fn handle_tick(&mut self, _app_state: &mut AppState, _ui_state: &mut UIState) -> WidgetResult {
        WidgetResult::Handled
    }

    /// Refreshes cached or derived dialog data after [`regenerator2000_core::Core::apply_action`]
    /// mutates [`AppState`] while the dialog remains open.
    fn refresh(&mut self, _app_state: &AppState) {}
}

/// Builds a bordered modal dialog block with a right-aligned `[x]` close affordance.
#[must_use]
pub fn create_dialog_block<'title>(title: &'title str, theme: &Theme) -> Block<'title> {
    Block::default()
        .borders(Borders::ALL)
        .title(title)
        .title_top(Line::from("[x]").alignment(Alignment::Right))
        .border_style(Style::default().fg(theme.dialog_border))
        .style(Style::default().bg(theme.dialog_bg).fg(theme.dialog_fg))
}

/// Returns `true` when `(col, row)` falls inside `rect`.
#[must_use]
pub(crate) const fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x
        && col < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

/// Replaces a leading `$HOME` directory prefix with `~` for compact path display.
#[must_use]
pub(crate) fn abbreviate_home(path: &Path) -> String {
    if let Some(home) = env::var_os("HOME").filter(|h| !h.is_empty())
        && let Ok(stripped) = path.strip_prefix(Path::new(&home))
    {
        return if stripped.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", stripped.to_string_lossy())
        };
    }
    path.to_string_lossy().into_owned()
}

/// Strips whitespace and an optional leading `'$'` prefix from a hex address input.
#[must_use]
pub(crate) fn strip_hex_prefix(raw: &str) -> &str {
    raw.trim().trim_start_matches('$')
}

/// Appends an uppercase hex digit to `buf` while ignoring `'$'` and stripping a leading `0x`/`0X`.
pub(crate) fn push_filtered_hex_char(buf: &mut String, c: char, max_len: usize) {
    if c == '$' {
        return;
    }
    if matches!(c, 'x' | 'X') && buf == "0" {
        buf.clear();
        return;
    }
    if buf.len() < max_len && c.is_ascii_hexdigit() {
        buf.push(c.to_ascii_uppercase());
    }
}

/// Parses a 16-bit hexadecimal address string (with optional leading `'$'`).
pub(crate) fn parse_hex_u16(raw: &str, field_name: &str) -> Result<u16, String> {
    let trimmed = strip_hex_prefix(raw);
    if trimmed.is_empty() {
        return Err(format!(
            "{field_name} cannot be empty (expected 4-digit hex)"
        ));
    }
    u16::from_str_radix(trimmed, 16)
        .map_err(|_| format!("Invalid {field_name} '{raw}' (expected 16-bit hexadecimal)"))
}

/// Advances or rewinds focus circularly across `fields`.
///
/// Returns `current` unchanged if `fields` is empty.
#[must_use]
pub(crate) fn step_focus<T: PartialEq + Copy>(fields: &[T], current: T, delta: isize) -> T {
    if fields.is_empty() {
        return current;
    }
    let Some(pos) = fields.iter().position(|&f| f == current) else {
        return fields[0];
    };
    let len = fields.len();
    let next = if delta >= 0 {
        (pos + delta.cast_unsigned()) % len
    } else {
        let step = delta.unsigned_abs() % len;
        (pos + len - step) % len
    };
    fields[next]
}

/// Descriptor for one button in a centered modal button row.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DialogButton<'label> {
    pub label: &'label str,
    pub active: bool,
    pub focused_fg: Color,
    pub unfocused_fg: Color,
}

/// Terminal text-input cursor anchor inside a rendered dialog row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CursorTarget {
    pub row_area: Rect,
    pub col_offset: u16,
}

/// Renders a centered row of [`DialogButton`] entries separated by spaces.
pub(crate) fn render_dialog_buttons(
    f: &mut Frame,
    area: Rect,
    ui_state: &UIState,
    buttons: &[DialogButton<'_>],
) {
    let theme = &ui_state.theme;
    let mut spans = Vec::with_capacity(buttons.len().saturating_mul(2));
    for (idx, btn) in buttons.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("   "));
        }
        let style = if btn.active {
            Style::default()
                .fg(btn.focused_fg)
                .bg(theme.menu_selected_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(btn.unfocused_fg)
        };
        spans.push(Span::styled(btn.label, style));
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
        area,
    );
}

/// Strips terminal control characters (including ANSI/OSC escape sequences) from `text`.
///
/// Returns [`Cow::Borrowed`] without allocating when `text` contains no control characters.
#[must_use]
pub fn sanitize_terminal_text(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.chars().filter(|c| !c.is_control()).collect())
}

/// Places the blinking terminal cursor within `row_area` at `col_offset` clamped to its right edge.
pub(crate) fn place_dialog_cursor(f: &mut Frame, cursor_target: Option<CursorTarget>) {
    if let Some(CursorTarget {
        row_area,
        col_offset,
    }) = cursor_target
        && row_area.width > 0
        && row_area.height > 0
    {
        let cursor_x = row_area
            .x
            .saturating_add(col_offset)
            .min(row_area.right().saturating_sub(1));
        f.set_cursor_position((cursor_x, row_area.y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn test_create_dialog_block_renders_title_and_close_button() {
        let theme = Theme::default();
        let block = create_dialog_block(" Test Dialog ", &theme);
        let backend = TestBackend::new(40, 5);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");

        terminal
            .draw(|f| {
                f.render_widget(block, Rect::new(0, 0, 40, 5));
            })
            .expect("drawing dialog block should succeed");

        let top_row: String = (0..40)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 0))
                    .map_or("", |c| c.symbol())
            })
            .collect();
        assert!(top_row.contains("Test Dialog"));
        assert!(top_row.contains("[x]"));
    }

    #[test]
    fn test_sanitize_terminal_text_strips_control_sequences_and_borrows_clean_text() {
        let clean = "hello_world.prg";
        assert!(matches!(
            sanitize_terminal_text(clean),
            Cow::Borrowed("hello_world.prg")
        ));

        let evil = "bad\x1b]2;pwned\x07\n\r\tname.prg";
        let sanitized = sanitize_terminal_text(evil);
        assert_eq!(sanitized.as_ref(), "bad]2;pwnedname.prg");
        assert!(!sanitized.chars().any(char::is_control));
    }
}
