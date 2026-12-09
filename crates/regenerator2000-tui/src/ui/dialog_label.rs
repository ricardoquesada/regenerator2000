//! Modal dialog (`l`) for editing user labels and Tier 2 symbolic offsets.
//!
//! [`LabelDialog`] accepts plain assembler identifiers (`[A-Za-z_][A-Za-z0-9_]*`) and Tier 2
//! global symbolic offset expressions (`zp_ptr + 1`, `SCREEN_RAM + $28`). `Tab` and `Space` toggle
//! local scope. `Enter` checks input via [`AppState::validate_user_label_or_address_offset`] so
//! invalid names never close the dialog or delete typed input.

use crate::state::actions::AppAction;
use crate::state::{Addr, AppState, LabelLocality, Location, RegionId};
use crate::ui::scoped_input::{ScopeLock, ScopedInputEvent, ScopedInputModal};
use crate::ui::widget::{Widget, WidgetResult};
use crate::ui_state::UIState;
use crossterm::event::{KeyEvent, MouseEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use std::borrow::Cow;

const HINT_TEXT: &str =
    "Enter label name (e.g. init_screen), offset (e.g. zp_ptr + 1), or empty to clear";
const PRE_LABEL_HINT_TEXT: &str = "Enter pre-label name (e.g. stub_src) or empty to clear";

/// Target entity edited by [`LabelDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelDialogTarget {
    /// Standard user label or Tier 2 global symbolic offset at `(address, location)`.
    Address {
        /// Target 6502 memory address under edit.
        address: Addr,
        /// Canonical [`Location`] owning this label or Tier 2 offset.
        location: Location,
    },
    /// Physical storage `pre_label` emitted before the pseudo-PC directive of [`RegionId`].
    RegionPreLabel {
        /// Identifier of the target [`AddressRegion`](crate::state::AddressRegion).
        region_id: RegionId,
        /// Physical storage [`Addr`] emitted before the pseudo-PC directive.
        physical_address: Addr,
    },
}

/// Modal dialog for setting or deleting a user label, Tier 2 symbolic offset, or region
/// `pre_label`.
pub struct LabelDialog {
    /// Shared single-line input editor, scope focus state, and inline error state.
    pub(crate) modal: ScopedInputModal,
    /// Destination entity updated when submitting this dialog.
    pub target: LabelDialogTarget,
    /// Whether plain identifiers create a local label or a global label.
    pub locality: LabelLocality,
}

impl LabelDialog {
    /// Creates a [`LabelDialog`] for `(address, location)` and pre-populates `current_label` when present.
    #[must_use]
    pub fn new(
        current_label: Option<&str>,
        address: Addr,
        location: Location,
        locality: LabelLocality,
    ) -> Self {
        Self {
            modal: ScopedInputModal::new(current_label, ScopeLock::Unlocked),
            target: LabelDialogTarget::Address { address, location },
            locality,
        }
    }

    /// Creates a [`LabelDialog`] editing the physical storage `pre_label` of `region_id`.
    #[must_use]
    pub fn new_with_region_pre_label(
        current_pre_label: Option<&str>,
        region_id: RegionId,
        physical_address: Addr,
    ) -> Self {
        Self {
            modal: ScopedInputModal::new(current_pre_label, ScopeLock::Locked),
            target: LabelDialogTarget::RegionPreLabel {
                region_id,
                physical_address,
            },
            locality: LabelLocality::Global,
        }
    }
}

impl Widget for LabelDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let (title, checkbox_label, hint) = match self.target {
            LabelDialogTarget::Address { .. } => {
                let checkbox_label = match self.locality {
                    LabelLocality::Local => "[X] Local Label",
                    LabelLocality::Global => "[ ] Local Label",
                };
                (
                    Cow::Borrowed(" Enter Label Name "),
                    checkbox_label,
                    HINT_TEXT,
                )
            }
            LabelDialogTarget::RegionPreLabel {
                region_id,
                physical_address,
            } => (
                Cow::Owned(format!(
                    " Enter Pre-Label for R{} (storage ${:04X}) ",
                    region_id.0, physical_address.0
                )),
                "[X] Global storage label (before pseudo-PC)",
                PRE_LABEL_HINT_TEXT,
            ),
        };
        ui_state.active_dialog_area =
            self.modal
                .render(f, area, &ui_state.theme, &title, checkbox_label, hint);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        match self.modal.handle_key(key) {
            ScopedInputEvent::Cancel => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            ScopedInputEvent::Submit => {
                let label_name = self.modal.current_text().trim().to_string();
                match self.target {
                    LabelDialogTarget::Address { address, location } => {
                        let site_loc = app_state
                            .disassembly
                            .get(ui_state.cursor_index)
                            .filter(|l| {
                                l.external_label_address.is_none()
                                    && !app_state.is_line_non_addressable(l)
                            })
                            .map(|l| app_state.line_location(l));
                        // Check input before emitting `AppAction::ApplyLabel`.
                        // Returning `WidgetResult::Handled` on error keeps user text and
                        // `dialog_queue` intact.
                        if let Err(err) = app_state.validate_user_label_or_address_offset_at(
                            location,
                            address,
                            &label_name,
                            self.locality,
                            site_loc,
                        ) {
                            return self.modal.fail_validation(err, ui_state);
                        }
                        self.modal.error_message = None;
                        WidgetResult::Action(AppAction::ApplyLabel {
                            address,
                            location,
                            name: label_name,
                            is_local: self.locality == LabelLocality::Local,
                        })
                    }
                    LabelDialogTarget::RegionPreLabel { region_id, .. } => {
                        match app_state
                            .validate_region_pre_label(Some(&label_name), Some(region_id))
                        {
                            Ok(pre_label) => {
                                self.modal.error_message = None;
                                WidgetResult::Action(AppAction::SetRegionPreLabel {
                                    region_id,
                                    pre_label,
                                })
                            }
                            Err(err) => self.modal.fail_validation(err.to_string(), ui_state),
                        }
                    }
                }
            }
            ScopedInputEvent::ToggleScope => {
                self.locality = match self.locality {
                    LabelLocality::Local => LabelLocality::Global,
                    LabelLocality::Global => LabelLocality::Local,
                };
                WidgetResult::Handled
            }
            ScopedInputEvent::Handled | ScopedInputEvent::Ignored => WidgetResult::Handled,
        }
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        _app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        match self.modal.handle_mouse(mouse) {
            ScopedInputEvent::Cancel => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            ScopedInputEvent::ToggleScope => {
                self.locality = match self.locality {
                    LabelLocality::Local => LabelLocality::Global,
                    LabelLocality::Global => LabelLocality::Local,
                };
                WidgetResult::Handled
            }
            _ => WidgetResult::Handled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::process_key_event;
    use crate::state::{AddressRegion, BlockType, Label, LabelKind, LabelType, RegionKind};
    use crate::theme::Theme;
    use crate::ui::dialog_keyboard_shortcut::ShortcutsDialog;
    use crate::ui::scoped_input::test_support::{DialogHarness, render_widget_text};
    use crossterm::event::{KeyCode, KeyModifiers};
    use regenerator2000_core::Core;

    fn render_active_dialog_text(core: &Core, ui_state: &mut UIState) -> String {
        let Some(dialog) = ui_state.active_dialog.take() else {
            return String::new();
        };
        let rendered = render_widget_text(dialog.as_ref(), &core.state, ui_state);
        ui_state.active_dialog = Some(dialog);
        rendered
    }

    #[test]
    fn test_label_dialog_input_filtering_scope_toggle_and_submit() {
        let mut h = DialogHarness::new(
            LabelDialog::new(
                Some("init"),
                Addr(0x1000),
                Location::Offset(0),
                LabelLocality::Global,
            ),
            AppState::new(),
        );

        // Accept `_` and alphanumeric characters, and filter out `!`, `#`, and `%`.
        h.type_str("_1!#%");
        assert_eq!(h.dialog.modal.current_text(), "init_1");

        // `Tab` moves focus to the local-label checkbox, and `Space` toggles `locality`.
        h.key(KeyCode::Tab);
        assert!(h.dialog.modal.editing_scope);
        h.key(KeyCode::Char(' '));
        assert_eq!(h.dialog.locality, LabelLocality::Local);

        let rendered = h.render();
        assert!(rendered.contains("init_1"));
        assert!(rendered.contains("[X] Local Label"));
        assert!(rendered.contains("Enter label name"));

        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::ApplyLabel {
                address: Addr(0x1000),
                location: Location::Offset(0),
                name: "init_1".to_string(),
                is_local: true,
            })
        );
    }

    #[test]
    fn test_label_dialog_symbolic_offset_expression_validation_and_submit() {
        let mut app_state = AppState::new();
        app_state.set_origin(Addr(0x2000));
        app_state.raw_data = vec![0xEA; 8];
        app_state.block_types = vec![BlockType::Code; 8];
        app_state
            .annotations
            .update(Location::Offset(0), |e| e.scope = Some(3));
        app_state.labels.insert(
            Location::external_base(Addr(0x00FB)),
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state.labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "loc_base".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::LocalUserDefined,
            }],
        );
        app_state.disassemble();

        let mut h = DialogHarness::new(
            LabelDialog::new(
                None,
                Addr(0x00FC),
                Location::external_base(Addr(0x00FC)),
                LabelLocality::Global,
            ),
            app_state,
        );
        h.type_str("zp_ptr + 99");
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert_eq!(h.dialog.modal.current_text(), "zp_ptr + 99");
        assert!(
            h.dialog
                .modal
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("$00FC") && m.contains("zp_ptr + 1"))
        );
        assert!(h.ui_state.status_message.as_deref().is_some_and(|m| {
            m.starts_with("Error: ") && m.contains("$00FC") && m.contains("zp_ptr + 1")
        }));
        assert!(h.render().contains("zp_ptr + 1"));

        // `Backspace` deletes the inline error and restores the hint text.
        h.key(KeyCode::Backspace);
        assert!(h.dialog.modal.error_message.is_none());
        assert!(h.render().contains("Enter label name"));

        h.key(KeyCode::Backspace);
        h.type_str("1");
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::ApplyLabel {
                address: Addr(0x00FC),
                location: Location::external_base(Addr(0x00FC)),
                name: "zp_ptr + 1".to_string(),
                is_local: false,
            })
        );

        h.dialog = LabelDialog::new(
            None,
            Addr(0x00FC),
            Location::external_base(Addr(0x00FC)),
            LabelLocality::Global,
        );
        h.type_str("zp_ptr + $1");
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::ApplyLabel {
                address: Addr(0x00FC),
                location: Location::external_base(Addr(0x00FC)),
                name: "zp_ptr + $1".to_string(),
                is_local: false,
            })
        );

        // Cursor outside `$2000..=$2003` rejects `loc_base`, while cursor inside resolves it.
        h.ui_state.cursor_index = h
            .app_state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x2005) && l.external_label_address.is_none())
            .expect("instruction at $2005 must exist");
        h.dialog = LabelDialog::new(
            Some("loc_base + 16"),
            Addr(0x2010),
            Location::external_base(Addr(0x2010)),
            LabelLocality::Global,
        );
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);

        h.ui_state.cursor_index = h
            .app_state
            .disassembly
            .iter()
            .position(|l| l.address == Addr(0x2001) && l.external_label_address.is_none())
            .expect("instruction at $2001 must exist");
        h.dialog = LabelDialog::new(
            Some("loc_base + 16"),
            Addr(0x2010),
            Location::external_base(Addr(0x2010)),
            LabelLocality::Global,
        );
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::ApplyLabel {
                address: Addr(0x2010),
                location: Location::external_base(Addr(0x2010)),
                name: "loc_base + 16".to_string(),
                is_local: false,
            })
        );
    }

    #[test]
    fn test_label_dialog_non_destructive_enter_retains_input_and_dialog_queue() {
        let mut core = Core::new();
        core.state.set_origin(Addr(0x1000));
        core.state.raw_data = vec![0xEA; 16];
        core.state.block_types = vec![BlockType::Code; 16];
        core.state.labels.insert(
            Location::external_base(Addr(0x00FB)),
            vec![Label {
                name: "zp_ptr".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        core.state.disassemble();

        let mut ui_state = UIState::new(Theme::default());
        ui_state.active_dialog = Some(Box::new(LabelDialog::new(
            None,
            Addr(0x00FC),
            Location::external_base(Addr(0x00FC)),
            LabelLocality::Global,
        )));
        ui_state.dialog_queue.push(Box::new(ShortcutsDialog::new()));

        let press = |core: &mut Core, ui: &mut UIState, code: KeyCode, mods: KeyModifiers| {
            process_key_event(core, ui, KeyEvent::new(code, mods));
        };
        let clear_all = |core: &mut Core, ui: &mut UIState| {
            press(core, ui, KeyCode::Char('e'), KeyModifiers::CONTROL);
            press(core, ui, KeyCode::Char('u'), KeyModifiers::CONTROL);
        };
        let type_str = |text: &str, core: &mut Core, ui: &mut UIState| {
            for ch in text.chars() {
                press(core, ui, KeyCode::Char(ch), KeyModifiers::NONE);
            }
        };

        let invalid_inputs = [
            ("zp_ptr", "already exists"),
            ("(foo)", "Invalid label name"),
            ("foo:bar", "Invalid label name"),
            ("123", "Invalid label name"),
            ("my label", "Invalid label name"),
            ("$0400", "Invalid label name"),
            ("zp_ptr + 99", "$00FC"),
        ];

        for (bad_input, expected_err_substr) in invalid_inputs {
            clear_all(&mut core, &mut ui_state);
            assert!(
                render_active_dialog_text(&core, &mut ui_state).contains("Enter label name"),
                "Editing must clear inline error before typing '{bad_input}'"
            );

            type_str(bad_input, &mut core, &mut ui_state);
            press(&mut core, &mut ui_state, KeyCode::Enter, KeyModifiers::NONE);

            assert_eq!(
                ui_state.dialog_queue.len(),
                1,
                "Invalid Enter on '{bad_input}' must NOT close LabelDialog or promote dialog_queue"
            );
            let frame = render_active_dialog_text(&core, &mut ui_state);
            assert!(frame.contains("Enter Label Name") && frame.contains(bad_input));
            assert!(frame.contains(expected_err_substr));
            assert!(
                ui_state.status_bar.message.starts_with("Error: ")
                    && ui_state.status_bar.message.contains(expected_err_substr)
            );
        }

        // Toggle `[X] Local Label` to clear the error and accept `".local_ok"` as `"local_ok"`.
        clear_all(&mut core, &mut ui_state);
        type_str(".local_ok", &mut core, &mut ui_state);
        press(&mut core, &mut ui_state, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(ui_state.dialog_queue.len(), 1);
        assert!(render_active_dialog_text(&core, &mut ui_state).contains("Invalid label name"));

        press(&mut core, &mut ui_state, KeyCode::Tab, KeyModifiers::NONE);
        press(
            &mut core,
            &mut ui_state,
            KeyCode::Char(' '),
            KeyModifiers::NONE,
        );
        let toggled_frame = render_active_dialog_text(&core, &mut ui_state);
        assert!(toggled_frame.contains("[X] Local Label"));
        assert!(toggled_frame.contains("Enter label name"));

        press(&mut core, &mut ui_state, KeyCode::Enter, KeyModifiers::NONE);
        assert!(ui_state.dialog_queue.is_empty());
        assert!(render_active_dialog_text(&core, &mut ui_state).contains("Keyboard Shortcuts"));
        assert!(
            core.state
                .labels
                .get(&Location::external_base(Addr(0x00FC)))
                .is_some_and(|v| v.iter().any(|l| l.name == "local_ok"))
        );
    }

    #[test]
    fn test_label_dialog_ignores_ctrl_j_m_o_newlines() {
        let sanitized = LabelDialog::new(
            Some("my\r\n_label"),
            Addr(0x00FC),
            Location::external_base(Addr(0x00FC)),
            LabelLocality::Global,
        );
        assert_eq!(sanitized.modal.textarea.lines().len(), 1);
        assert_eq!(sanitized.modal.current_text(), "my_label");

        let mut h = DialogHarness::new(
            LabelDialog::new(
                None,
                Addr(0x00FC),
                Location::external_base(Addr(0x00FC)),
                LabelLocality::Global,
            ),
            AppState::new(),
        );
        h.type_str("zp_ptr + 1");
        for ctrl_ch in ['j', 'm', 'o', 'J', 'M', 'O'] {
            h.key_mod(KeyCode::Char(ctrl_ch), KeyModifiers::CONTROL);
        }
        for alt_ch in ['a', 'j', 'm', 'x'] {
            h.key_mod(KeyCode::Char(alt_ch), KeyModifiers::ALT);
        }
        assert_eq!(h.dialog.modal.textarea.lines().len(), 1);
        assert_eq!(h.dialog.modal.current_text(), "zp_ptr + 1");

        // `Ctrl+U` deletes the line, and subsequent typing keeps 1 line.
        h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
        for ctrl_ch in ['j', 'm', 'o'] {
            h.key_mod(KeyCode::Char(ctrl_ch), KeyModifiers::CONTROL);
        }
        h.type_str("foo");
        assert_eq!(h.dialog.modal.textarea.lines().len(), 1);
        assert_eq!(h.dialog.modal.current_text(), "foo");
    }

    #[test]
    fn test_label_dialog_region_pre_label_validation_and_submit() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        app_state.labels.insert(
            Location::Offset(0),
            vec![Label {
                name: "taken_lbl".to_string(),
                kind: LabelKind::User,
                label_type: LabelType::UserDefined,
            }],
        );
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0334),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1")
            .apply(&mut app_state);

        let mut h = DialogHarness::new(
            LabelDialog::new_with_region_pre_label(None, RegionId(1), Addr(0x0808)),
            app_state,
        );
        let rendered = render_widget_text(&h.dialog, &h.app_state, &mut h.ui_state);
        assert!(
            rendered.contains("Enter Pre-Label for R1 (storage $0808)"),
            "Pre-Label dialog missing storage title:\n{rendered}"
        );
        assert!(
            rendered.contains("[X] Global storage label (before pseudo-PC)"),
            "Locked global pre-label checkbox should show [X]:\n{rendered}"
        );

        // Invalid syntax retains dialog and preserves input.
        h.type_str("123bad");
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .modal
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("pre-label")),
            "expected invalid pre-label error: {:?}",
            h.dialog.modal.error_message
        );

        // Collision with existing label also keeps dialog open.
        h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
        h.type_str("taken_lbl");
        assert_eq!(h.key(KeyCode::Enter), WidgetResult::Handled);
        assert!(
            h.dialog
                .modal
                .error_message
                .as_deref()
                .is_some_and(|e| e.contains("collides")),
            "expected duplicate pre-label error: {:?}",
            h.dialog.modal.error_message
        );

        // Valid name emits `SetRegionPreLabel`.
        h.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
        h.type_str("stub_src");
        assert_eq!(
            h.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::SetRegionPreLabel {
                region_id: RegionId(1),
                pre_label: Some("stub_src".to_string()),
            })
        );

        // Empty input emits `SetRegionPreLabel { pre_label: None }`.
        let mut h_clear = DialogHarness::new(
            LabelDialog::new_with_region_pre_label(Some("stub_src"), RegionId(1), Addr(0x0808)),
            h.app_state,
        );
        h_clear.key_mod(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(
            h_clear.key(KeyCode::Enter),
            WidgetResult::Action(AppAction::SetRegionPreLabel {
                region_id: RegionId(1),
                pre_label: None,
            })
        );
    }

    #[test]
    fn test_label_dialog_mouse_input_checkbox_locked_and_outside_close() {
        use crossterm::event::{MouseButton, MouseEventKind};

        let click = |col: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        };

        let mut h = DialogHarness::new(
            LabelDialog::new(
                Some("abcd"),
                Addr(0x1000),
                Location::Offset(0),
                LabelLocality::Global,
            ),
            AppState::new(),
        );
        h.render();
        let dialog_area = h.ui_state.active_dialog_area;
        // Input box inner is at (dialog_area.x + 2, dialog_area.y + 2); checkbox is at y + 4.
        let checkbox_row = dialog_area.y + 4;
        assert_eq!(
            h.mouse(click(dialog_area.x + 2, checkbox_row)),
            WidgetResult::Handled
        );
        assert!(h.dialog.modal.editing_scope);
        assert_eq!(h.dialog.locality, LabelLocality::Local);

        // Clicking inside input focuses it back, clears Shift+Left selection, and moves cursor to col 1.
        assert_eq!(
            h.mouse(click(dialog_area.x + 4, dialog_area.y + 2)),
            WidgetResult::Handled
        );
        assert!(!h.dialog.modal.editing_scope);
        h.key_mod(KeyCode::Left, KeyModifiers::SHIFT);
        assert!(h.dialog.modal.textarea.is_selecting());
        assert_eq!(
            h.mouse(click(dialog_area.x + 3, dialog_area.y + 2)),
            WidgetResult::Handled
        );
        assert!(!h.dialog.modal.textarea.is_selecting());
        assert_eq!(h.dialog.modal.textarea.cursor().1, 1);

        // Clicking outside closes the dialog.
        assert_eq!(h.mouse(click(0, 0)), WidgetResult::Close);

        // Locked pre-label checkbox focuses without toggling locality.
        let mut locked = DialogHarness::new(
            LabelDialog::new_with_region_pre_label(None, RegionId(1), Addr(0x0808)),
            AppState::new(),
        );
        locked.render();
        let locked_area = locked.ui_state.active_dialog_area;
        assert_eq!(
            locked.mouse(click(locked_area.x + 2, locked_area.y + 4)),
            WidgetResult::Handled
        );
        assert!(locked.dialog.modal.editing_scope);
        assert_eq!(locked.dialog.locality, LabelLocality::Global);
    }
}
