//! Shared Ratatui widget trait and dialog frame helpers for TUI panes and modals.

use crate::state::AppState;
use crate::state::actions::AppAction;
use crate::theme::Theme;
use crate::ui_state::UIState;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui_textarea::{CursorMove, TextArea};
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

    /// Handles a left-click on the top-right `[x]` close affordance.
    ///
    /// By default returns [`WidgetResult::Close`], closing the active dialog. Dialogs with an
    /// active sub-dialog or picker popup can override this to dismiss only the inner overlay.
    fn handle_close_click(&mut self) -> WidgetResult {
        WidgetResult::Close
    }
}

/// Returns `true` when `mouse` is a left-button press on the top-right `[x]` region of `area`.
#[must_use]
pub(crate) const fn is_close_button_click(area: Rect, mouse: MouseEvent) -> bool {
    area.width > 0
        && area.height > 0
        && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        && mouse.row == area.y
        && mouse.column >= area.right().saturating_sub(4)
        && mouse.column < area.right()
}

/// Routes a `[x]` close click through an optional `sub_dialog`, clearing it when it closes.
pub(crate) fn handle_sub_dialog_close(sub_dialog: &mut Option<Box<dyn Widget>>) -> WidgetResult {
    if let Some(sub) = sub_dialog {
        if sub.handle_close_click() == WidgetResult::Close {
            *sub_dialog = None;
        }
        WidgetResult::Handled
    } else {
        WidgetResult::Close
    }
}

/// Forwards `key` to a single-line [`TextArea`], ignoring `Ctrl+J`, `Ctrl+M`, and `Ctrl+O`
/// so the editor never inserts embedded newlines.
pub(crate) fn single_line_textarea_input(textarea: &mut TextArea<'_>, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('j' | 'J' | 'm' | 'M' | 'o' | 'O'))
    {
        return false;
    }
    textarea.input(key)
}

/// Returns the terminal display column width of `text` (accounting for wide Unicode glyphs).
#[must_use]
pub(crate) fn display_width(text: &str) -> usize {
    Span::raw(text).width()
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

/// Maps a click inside a 1-cell-bordered list popup to its item index using scroll `offset`.
#[must_use]
pub(crate) const fn popup_clicked_index(
    popup_area: Rect,
    offset: usize,
    mouse: MouseEvent,
) -> Option<usize> {
    let inner = Rect::new(
        popup_area.x.saturating_add(1),
        popup_area.y.saturating_add(1),
        popup_area.width.saturating_sub(2),
        popup_area.height.saturating_sub(2),
    );
    if rect_contains(inner, mouse.column, mouse.row) {
        Some(offset.saturating_add(mouse.row.saturating_sub(inner.y) as usize))
    } else {
        None
    }
}

/// Moves `textarea`'s cursor to the clicked cell inside a 1-cell-bordered `outer_area`.
pub(crate) fn jump_textarea_cursor(
    textarea: &mut TextArea<'_>,
    outer_area: Rect,
    mouse: MouseEvent,
    single_line: bool,
) {
    let inner = Rect::new(
        outer_area.x.saturating_add(1),
        outer_area.y.saturating_add(1),
        outer_area.width.saturating_sub(2),
        outer_area.height.saturating_sub(2),
    );
    if rect_contains(inner, mouse.column, mouse.row) {
        let rel_row = if single_line {
            0
        } else {
            mouse.row.saturating_sub(inner.y)
        };
        let rel_col = mouse.column.saturating_sub(inner.x);
        textarea.cancel_selection();
        textarea.move_cursor(CursorMove::Jump(rel_row, rel_col));
    }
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

/// Renders a row of [`DialogButton`] entries separated by `gap` with `alignment`, returning
/// their screen-space hit-test rectangles in the same order as `buttons`.
#[must_use]
pub(crate) fn render_dialog_buttons(
    f: &mut Frame,
    area: Rect,
    ui_state: &UIState,
    buttons: &[DialogButton<'_>],
    alignment: Alignment,
    gap: &str,
) -> Vec<Rect> {
    let gap_width = u16::try_from(gap.chars().count()).unwrap_or(u16::MAX);

    let theme = &ui_state.theme;
    let mut spans = Vec::with_capacity(buttons.len().saturating_mul(2));
    let mut widths = Vec::with_capacity(buttons.len());
    let mut total_w = 0u16;

    for (idx, btn) in buttons.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw(gap));
            total_w = total_w.saturating_add(gap_width);
        }
        let w = u16::try_from(btn.label.chars().count()).unwrap_or(u16::MAX);
        widths.push(w);
        total_w = total_w.saturating_add(w);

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
    f.render_widget(Paragraph::new(Line::from(spans)).alignment(alignment), area);

    let offset_x = match alignment {
        Alignment::Left => 0,
        Alignment::Center => (area.width / 2).saturating_sub(total_w / 2),
        Alignment::Right => area.width.saturating_sub(total_w),
    };
    let start_x = area.x.saturating_add(offset_x);
    let mut rects = Vec::with_capacity(buttons.len());
    let mut cur_x = start_x;
    let row_h = u16::from(area.height > 0);
    for w in widths {
        let clipped_w = w.min(area.right().saturating_sub(cur_x));
        let rect = if clipped_w > 0 && row_h > 0 {
            Rect::new(cur_x, area.y, clipped_w, row_h)
        } else {
            Rect::default()
        };
        rects.push(rect);
        cur_x = cur_x.saturating_add(w).saturating_add(gap_width);
    }
    rects
}

/// Computes screen-space hit-test rectangles `(decrement, increment)` for `< value >` controls
/// rendered left-aligned inside `row_rect`.
#[must_use]
pub(crate) fn angle_bracket_rects(row_rect: Rect, text: &str) -> (Rect, Rect) {
    if row_rect.width == 0 || row_rect.height == 0 {
        return (Rect::default(), Rect::default());
    }
    let Some(lt_byte) = text.find('<') else {
        return (Rect::default(), Rect::default());
    };
    let Some(gt_byte) = text.rfind('>') else {
        return (Rect::default(), Rect::default());
    };
    let lt_idx = text[..lt_byte].chars().count();
    let gt_idx = text[..gt_byte].chars().count();
    if gt_idx <= lt_idx {
        return (Rect::default(), Rect::default());
    }

    let (dec_offset, dec_w, inc_offset, inc_w) = if gt_idx >= lt_idx + 3 {
        (lt_idx, 2u16, gt_idx - 1, 2u16)
    } else {
        (lt_idx, 1u16, gt_idx, 1u16)
    };

    let clip = |offset: usize, width: u16| -> Rect {
        let Ok(offset_u16) = u16::try_from(offset) else {
            return Rect::default();
        };
        let x = row_rect.x.saturating_add(offset_u16);
        let clipped_w = width.min(row_rect.right().saturating_sub(x));
        if clipped_w > 0 {
            Rect::new(x, row_rect.y, clipped_w, 1)
        } else {
            Rect::default()
        }
    };

    (clip(dec_offset, dec_w), clip(inc_offset, inc_w))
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

    #[test]
    fn test_render_dialog_buttons_returns_matching_rects() {
        let ui_state = UIState::new(Theme::default());
        let buttons = [
            DialogButton {
                label: " < Save > ",
                active: true,
                focused_fg: ui_state.theme.highlight_fg,
                unfocused_fg: ui_state.theme.dialog_fg,
            },
            DialogButton {
                label: " < Cancel > ",
                active: false,
                focused_fg: ui_state.theme.highlight_fg,
                unfocused_fg: ui_state.theme.dialog_fg,
            },
        ];
        let backend = TestBackend::new(40, 3);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        let mut rects = Vec::new();
        terminal
            .draw(|f| {
                rects = render_dialog_buttons(
                    f,
                    Rect::new(0, 1, 40, 1),
                    &ui_state,
                    &buttons,
                    Alignment::Center,
                    "   ",
                );
            })
            .expect("drawing dialog buttons should succeed");

        assert_eq!(rects.len(), 2);
        let row: String = (0..40)
            .map(|x| {
                terminal
                    .backend()
                    .buffer()
                    .cell((x, 1))
                    .map_or("", |c| c.symbol())
            })
            .collect();
        let save_col = row.find(" < Save > ").expect("Save button rendered") as u16;
        let cancel_col = row.find(" < Cancel > ").expect("Cancel button rendered") as u16;
        assert_eq!(rects[0], Rect::new(save_col, 1, 10, 1));
        assert_eq!(rects[1], Rect::new(cancel_col, 1, 12, 1));
    }

    #[test]
    fn test_angle_bracket_rects() {
        let row = Rect::new(10, 5, 40, 1);
        let text = "Theme: < Nord >";
        let (dec, inc) = angle_bracket_rects(row, text);
        // '<' is at index 7, '>' is at index 14.
        assert_eq!(dec, Rect::new(17, 5, 2, 1));
        assert_eq!(inc, Rect::new(23, 5, 2, 1));

        // Narrow/missing edge cases return empty rects.
        assert_eq!(
            angle_bracket_rects(Rect::new(10, 5, 5, 1), text),
            (Rect::default(), Rect::default())
        );
        assert_eq!(
            angle_bracket_rects(row, "No brackets"),
            (Rect::default(), Rect::default())
        );
    }
}
