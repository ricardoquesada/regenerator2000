//! Mouse event handling, scroll wheel actions, and click/drag selection logic for the disassembly view.
//!
//! This module processes mouse scroll wheel inputs (moving cursor up/down), left clicks inside
//! the disassembly pane (positioning cursor and sub-cursor), and click-and-drag range selection events.

use super::layout::visual_line_counts;
use super::navigation;
use crate::state::actions::AppAction;
use crate::ui::widget::WidgetResult;
use crate::ui_state::{DisassemblyClickTarget, UIState};
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use regenerator2000_core::state::AppState;

/// Handles mouse clicks, double-clicks, scrolling, and drag selections on the disassembly view with saturating math.
///
/// # Arguments
///
/// * `mouse` - The [`MouseEvent`] received from terminal input.
/// * `app_state` - Mutable reference to application state [`AppState`].
/// * `ui_state` - Mutable reference to UI state [`UIState`].
///
/// # Returns
///
/// [`WidgetResult::Action`] on double-clicking an operand or collapsed block,
/// [`WidgetResult::Handled`] if the mouse event was consumed inside the disassembly area,
/// or [`WidgetResult::Ignored`] if the click occurred outside bounds.
pub fn handle_mouse_events(
    mouse: MouseEvent,
    app_state: &mut AppState,
    ui_state: &mut UIState,
) -> WidgetResult {
    match mouse.kind {
        MouseEventKind::ScrollDown => {
            ui_state.last_disassembly_click.clear();
            navigation::sync_selection_on_move(ui_state);
            navigation::move_cursor_down(app_state, ui_state, 3);
            return WidgetResult::Handled;
        }
        MouseEventKind::ScrollUp => {
            ui_state.last_disassembly_click.clear();
            navigation::sync_selection_on_move(ui_state);
            navigation::move_cursor_up(app_state, ui_state, 3);
            return WidgetResult::Handled;
        }
        MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Drag(MouseButton::Left) => {}
        _ => return WidgetResult::Ignored,
    }

    let is_drag = matches!(mouse.kind, MouseEventKind::Drag(_));
    let area = ui_state.disassembly_area;

    let inner_area = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    };

    if mouse.column < inner_area.x
        || mouse.column >= inner_area.x.saturating_add(inner_area.width)
        || mouse.row < inner_area.y
        || mouse.row >= inner_area.y.saturating_add(inner_area.height)
    {
        return WidgetResult::Ignored;
    }

    let click_row = (mouse.row.saturating_sub(inner_area.y)) as usize;
    let visible_height = inner_area.height as usize;

    if app_state.disassembly.is_empty() {
        return WidgetResult::Handled;
    }

    let mut current_inst = ui_state.scroll_index;
    let mut current_sub = ui_state.scroll_sub_index;
    let mut current_y = 0;

    if current_inst >= app_state.disassembly.len() {
        current_inst = app_state.disassembly.len().saturating_sub(1);
        current_sub = 0;
    }

    while current_inst < app_state.disassembly.len() {
        let line = &app_state.disassembly[current_inst];
        let counts = visual_line_counts(line, app_state).total();
        let visible_part_count = counts.saturating_sub(current_sub);

        if click_row < current_y + visible_part_count {
            let shift_held = mouse.modifiers.contains(KeyModifiers::SHIFT);

            if is_drag || shift_held || ui_state.is_visual_mode {
                if ui_state.selection_start.is_none() {
                    ui_state.selection_start = Some(ui_state.cursor_index);
                }
            } else {
                ui_state.selection_start = None;
            }

            let new_sub = current_sub.saturating_add(click_row.saturating_sub(current_y));
            ui_state.cursor_index = current_inst;
            ui_state.sub_cursor_index = new_sub;

            if is_drag || shift_held || ui_state.is_visual_mode {
                ui_state.last_disassembly_click.clear();
                return WidgetResult::Handled;
            }

            let target = DisassemblyClickTarget {
                cursor_index: current_inst,
                sub_cursor_index: new_sub,
            };
            if ui_state.last_disassembly_click.register(target) {
                if line.is_collapsed {
                    return WidgetResult::Action(AppAction::ToggleCollapsedBlock);
                }
                if line.target_address.is_some() {
                    return WidgetResult::Action(AppAction::JumpToOperand);
                }
            }
            return WidgetResult::Handled;
        }

        current_y = current_y.saturating_add(visible_part_count);
        if current_y >= visible_height {
            break;
        }

        let mut next = current_inst + 1;
        while next < app_state.disassembly.len() {
            let l = &app_state.disassembly[next];
            if l.is_navigable() {
                break;
            }
            next += 1;
        }
        current_inst = next;
        current_sub = 0;
    }

    WidgetResult::Handled
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use regenerator2000_core::disassembler::{DisassemblyLine, DisassemblyLineKind};
    use regenerator2000_core::state::Addr;

    #[test]
    fn test_mouse_click_to_line_index() {
        let mut app_state = AppState::new();
        app_state.disassembly.push(DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xEA],
            mnemonic: "NOP".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        });

        let mut ui_state = UIState::new(Theme::default());
        ui_state.disassembly_area = Rect {
            x: 0,
            y: 0,
            width: 80,
            height: 24,
        };

        let mouse_event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 1, // inside inner area (y=1)
            modifiers: KeyModifiers::NONE,
        };

        let result = handle_mouse_events(mouse_event, &mut app_state, &mut ui_state);
        assert_eq!(result, WidgetResult::Handled);
        assert_eq!(ui_state.cursor_index, 0);
    }

    #[test]
    fn test_mouse_drag_selection_saturating_sub() {
        let mut app_state = AppState::new();
        app_state.disassembly.push(DisassemblyLine {
            address: Addr(0x1000),
            bytes: vec![0xEA],
            mnemonic: "NOP".to_string(),
            operand: String::new(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address: None,
            external_label_address: None,
            is_collapsed: false,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        });

        let mut ui_state = UIState::new(Theme::default());
        ui_state.disassembly_area = Rect {
            x: 0,
            y: 0,
            width: 80,
            height: 24,
        };

        // Click outside area bounds (column 0, row 0 -> border area)
        let mouse_event = MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };

        let result = handle_mouse_events(mouse_event, &mut app_state, &mut ui_state);
        assert_eq!(result, WidgetResult::Ignored);
    }

    fn test_line(
        address: u16,
        target_address: Option<Addr>,
        is_collapsed: bool,
    ) -> DisassemblyLine {
        DisassemblyLine {
            address: Addr(address),
            bytes: vec![0x4C, 0x00, 0x20],
            mnemonic: "JMP".to_string(),
            operand: "$2000".to_string(),
            comment: String::new(),
            line_comment: None,
            label: None,
            opcode: None,
            show_bytes: false,
            target_address,
            external_label_address: None,
            is_collapsed,
            kind: DisassemblyLineKind::Instruction,
            file_offset: Some(0),
            region_id: None,
        }
    }

    #[test]
    fn test_double_click_follows_operand_or_toggles_collapsed_block() {
        let mut app_state = AppState::new();
        app_state
            .disassembly
            .push(test_line(0x1000, Some(Addr(0x2000)), false));
        app_state.disassembly.push(test_line(0x1003, None, true));
        app_state.disassembly.push(test_line(0x1006, None, false));

        let mut ui_state = UIState::new(Theme::default());
        ui_state.disassembly_area = Rect::new(0, 0, 80, 24);

        let click_at = |row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row,
            modifiers: KeyModifiers::NONE,
        };

        // 1. Two clicks on row 1 (operand target) -> JumpToOperand.
        assert_eq!(
            handle_mouse_events(click_at(1), &mut app_state, &mut ui_state),
            WidgetResult::Handled
        );
        assert_eq!(
            handle_mouse_events(click_at(1), &mut app_state, &mut ui_state),
            WidgetResult::Action(AppAction::JumpToOperand)
        );

        // 2. Two clicks on row 2 (collapsed block) -> ToggleCollapsedBlock.
        assert_eq!(
            handle_mouse_events(click_at(2), &mut app_state, &mut ui_state),
            WidgetResult::Handled
        );
        assert_eq!(
            handle_mouse_events(click_at(2), &mut app_state, &mut ui_state),
            WidgetResult::Action(AppAction::ToggleCollapsedBlock)
        );

        // 3. Rapid clicks on different rows (row 1 then row 3) do not double-click.
        assert_eq!(
            handle_mouse_events(click_at(1), &mut app_state, &mut ui_state),
            WidgetResult::Handled
        );
        assert_eq!(
            handle_mouse_events(click_at(3), &mut app_state, &mut ui_state),
            WidgetResult::Handled
        );
        // Second click on row 3 (no target, not collapsed) returns Handled.
        assert_eq!(
            handle_mouse_events(click_at(3), &mut app_state, &mut ui_state),
            WidgetResult::Handled
        );
    }
}
