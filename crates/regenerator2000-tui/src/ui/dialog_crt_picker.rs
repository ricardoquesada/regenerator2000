//! Modal dialog for selecting a logical [`CartridgeView`] from a `.crt` cartridge image.

use crate::parser::crt::{CartridgeView, CrtHeader};
use crate::state::AppState;
use crate::ui::widget::{self, ClickTracker, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, ListItem, ListState, Paragraph};
use std::cell::Cell;
use std::path::PathBuf;

/// A selectable [`CartridgeView`] paired with its precomputed Shannon entropy (`0.0..=8.0`).
struct CrtViewEntry {
    view: CartridgeView,
    entropy: f32,
}

/// Dialog for selecting a logical [`CartridgeView`] from a `.crt` cartridge image.
pub struct CrtBankPickerDialog {
    views: Vec<CrtViewEntry>,
    selected_index: usize,
    file_path: PathBuf,
    crt_header: CrtHeader,
    dialog_area: Cell<Rect>,
    list_area: Cell<Rect>,
    list_offset: Cell<usize>,
    last_click: ClickTracker<usize>,
}

impl CrtBankPickerDialog {
    /// Creates a new [`CrtBankPickerDialog`], pre-selecting the hardware boot view when present.
    #[must_use]
    pub fn new(crt_header: CrtHeader, views: Vec<CartridgeView>, file_path: PathBuf) -> Self {
        let selected_index = views.iter().position(|v| v.is_boot_view).unwrap_or(0);
        let entries = views
            .into_iter()
            .map(|view| {
                let entropy = utils::calculate_entropy(&view.data);
                CrtViewEntry { view, entropy }
            })
            .collect();

        Self {
            views: entries,
            selected_index,
            file_path,
            crt_header,
            dialog_area: Cell::new(Rect::default()),
            list_area: Cell::new(Rect::default()),
            list_offset: Cell::new(0),
            last_click: ClickTracker::new(),
        }
    }

    /// Returns the currently highlighted row index.
    #[must_use]
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn move_up(&mut self) {
        if !self.views.is_empty() {
            if self.selected_index > 0 {
                self.selected_index -= 1;
            } else {
                self.selected_index = self.views.len() - 1;
            }
        }
    }

    fn move_down(&mut self) {
        if !self.views.is_empty() {
            if self.selected_index < self.views.len() - 1 {
                self.selected_index += 1;
            } else {
                self.selected_index = 0;
            }
        }
    }

    fn load_selected(&self, app_state: &mut AppState, ui_state: &mut UIState) -> WidgetResult {
        let Some(selected_entry) = self.views.get(self.selected_index) else {
            return WidgetResult::Handled;
        };

        match app_state.load_cartridge_view(&selected_entry.view, Some(self.file_path.clone())) {
            Ok(loaded_data) => {
                ui_state.restore_session(&loaded_data, app_state);
                WidgetResult::Close
            }
            Err(e) => {
                ui_state.set_status_message(format!("Error loading bank: {e}"));
                WidgetResult::Handled
            }
        }
    }

    /// Moves selection up by 10 entries, clamped to index `0`.
    fn page_up(&mut self) {
        self.selected_index = self.selected_index.saturating_sub(10);
    }

    /// Moves selection down by 10 entries, clamped to the last entry.
    fn page_down(&mut self) {
        if !self.views.is_empty() {
            self.selected_index = (self.selected_index + 10).min(self.views.len() - 1);
        }
    }
}

impl Widget for CrtBankPickerDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let raw_file_name = self
            .file_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        let sanitized_file_name = widget::sanitize_terminal_text(&raw_file_name);
        let file_name = if sanitized_file_name.is_empty() {
            "Unknown"
        } else {
            sanitized_file_name.as_ref()
        };

        let hardware_name = self.crt_header.hardware_name();
        let title =
            format!(" Select Bank from {file_name} [{hardware_name}] (Enter: Load, Esc: Cancel) ");
        let block = widget::create_dialog_block(&title, theme);

        // Keep Region column compact yet readable across long labels like `"ROML+ROMH (16K, Ultimax vectors)"`.
        let region_width = self
            .views
            .iter()
            .map(|entry| entry.view.label.chars().count())
            .max()
            .unwrap_or(20)
            .clamp(20, 32);

        let min_width = (region_width + 68).min(100) as u16;
        let area = utils::centered_rect_adaptive(80, min_width, 60, 14, area);
        self.dialog_area.set(area);
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);
        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Min(1)])
            .split(inner);
        self.list_area.set(layout[1]);

        let header_line = format!(
            "   {:<8} {:<region_width$} {:<11}  {:<5}  {:<5}  {}",
            "Bank", "Region", "Range", "Size", "Entry", "Entropy"
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                header_line,
                Style::default()
                    .fg(theme.dialog_fg)
                    .add_modifier(Modifier::BOLD),
            ))),
            layout[0],
        );

        let items: Vec<ListItem> = self
            .views
            .iter()
            .map(|entry| {
                let view = &entry.view;
                let start = view.origin;
                // Compute inclusive end address (`origin + len - 1`) without overflowing at `$FFFF`.
                let end = if view.data.is_empty() {
                    start
                } else {
                    let span = u16::try_from(view.data.len().saturating_sub(1)).unwrap_or(u16::MAX);
                    start.wrapping_add(span)
                };

                let bank_str = format!("Bank {:02}", view.bank);
                let addr_str = format!("${start:04X}-${end:04X}");
                let size_str = format!("${:04X}", view.data.len());
                let entry_str = view
                    .detection
                    .entry_point
                    .map_or_else(|| "---".to_string(), |ep| format!("${:04X}", ep.0));
                let entropy_str = format!("{:>5.2}", entry.entropy);
                let boot_marker = if view.is_boot_view { "  [Boot]" } else { "" };

                let content = format!(
                    "{bank_str:<8} {region:<region_width$} {addr_str:<11}  {size_str:<5}  {entry_str:<5}  {entropy_str}{boot_marker}",
                    region = view.label,
                );

                ListItem::new(Line::from(Span::styled(content, Style::default())))
            })
            .collect();

        let list = List::new(items)
            .highlight_style(
                Style::default()
                    .bg(theme.menu_selected_bg)
                    .fg(theme.menu_selected_fg)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol(">> ");

        let mut state = ListState::default();
        state.select(Some(self.selected_index));

        f.render_stateful_widget(list, layout[1], &mut state);
        self.list_offset.set(state.offset());
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        match key.code {
            KeyCode::Esc => WidgetResult::Close,
            KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => {
                self.move_up();
                WidgetResult::Handled
            }
            KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => {
                self.move_down();
                WidgetResult::Handled
            }
            KeyCode::Home => {
                self.selected_index = 0;
                WidgetResult::Handled
            }
            KeyCode::End => {
                self.selected_index = self.views.len().saturating_sub(1);
                WidgetResult::Handled
            }
            KeyCode::PageUp => {
                self.page_up();
                WidgetResult::Handled
            }
            KeyCode::PageDown => {
                self.page_down();
                WidgetResult::Handled
            }
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                self.page_up();
                WidgetResult::Handled
            }
            KeyCode::Char('d') if key.modifiers == KeyModifiers::CONTROL => {
                self.page_down();
                WidgetResult::Handled
            }
            KeyCode::Enter => self.load_selected(app_state, ui_state),
            _ => WidgetResult::Handled,
        }
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let dialog_area = self.dialog_area.get();
        if dialog_area.width == 0 || dialog_area.height == 0 {
            return WidgetResult::Handled;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.last_click.clear();
                self.move_up();
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown => {
                self.last_click.clear();
                self.move_down();
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    self.last_click.clear();
                    ui_state.set_status_message("Ready");
                    return WidgetResult::Close;
                }
                let list_area = self.list_area.get();
                if widget::rect_contains(list_area, mouse.column, mouse.row) {
                    let clicked_idx =
                        self.list_offset.get() + usize::from(mouse.row.saturating_sub(list_area.y));
                    if clicked_idx < self.views.len() {
                        self.selected_index = clicked_idx;
                        if self.last_click.register(clicked_idx) {
                            return self.load_selected(app_state, ui_state);
                        }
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
    use crate::parser::cartridge::ImportProfile;
    use crate::parser::crt::{CrtChip, CrtMachine, build_cartridge_views};
    use crate::state::{Addr, System};
    use crate::theme::Theme;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;

    fn make_ultimax_8k_rom(nmi: u16, reset: u16, irq: u16) -> Vec<u8> {
        let mut rom = vec![0x00; 0x2000];
        let reset_off = usize::from(reset.wrapping_sub(0xE000));
        if reset_off + 2 < 0x1FFA {
            rom[reset_off] = 0x78; // SEI
            rom[reset_off + 1] = 0x60; // RTS
        }
        rom[0x1FFA..0x1FFC].copy_from_slice(&nmi.to_le_bytes());
        rom[0x1FFC..0x1FFE].copy_from_slice(&reset.to_le_bytes());
        rom[0x1FFE..0x2000].copy_from_slice(&irq.to_le_bytes());
        rom
    }

    fn make_easyflash_header() -> CrtHeader {
        let mut bank0_roml = vec![0xEA; 0x2000];
        bank0_roml[0] = 0x4C;
        let bank0_romh = make_ultimax_8k_rom(0xE200, 0xE100, 0xE300);
        let bank1_roml = vec![0xAA; 0x2000];
        let bank1_romh = vec![0x55; 0x2000];

        CrtHeader {
            machine: CrtMachine::C64,
            version: 0x0100,
            hardware_type: 32, // EasyFlash
            exrom: 1,
            game: 0,
            subtype: 0,
            name: "EASYFLASH TEST".to_string(),
            chips: vec![
                CrtChip {
                    chip_type: 2,
                    bank: 0,
                    load_address: 0x8000,
                    data: bank0_roml,
                },
                CrtChip {
                    chip_type: 2,
                    bank: 0,
                    load_address: 0xA000,
                    data: bank0_romh,
                },
                CrtChip {
                    chip_type: 2,
                    bank: 1,
                    load_address: 0x8000,
                    data: bank1_roml,
                },
                CrtChip {
                    chip_type: 2,
                    bank: 1,
                    load_address: 0xA000,
                    data: bank1_romh,
                },
            ],
        }
    }

    fn make_ar3_header() -> CrtHeader {
        let mut bank0 = vec![0x00; 0x2000];
        bank0[0] = 0xEA;
        let mut bank1 = vec![0x00; 0x2000];
        bank1[0..2].copy_from_slice(&0x8009_u16.to_le_bytes());
        bank1[2..4].copy_from_slice(&0x8009_u16.to_le_bytes());
        bank1[4..9].copy_from_slice(b"\xC3\xC2\xCD\x38\x30");
        bank1[9] = 0x60;

        CrtHeader {
            machine: CrtMachine::C64,
            version: 0x0100,
            hardware_type: 35, // Action Replay MK3 (boots on Bank 1)
            exrom: 0,
            game: 1,
            subtype: 0,
            name: "AR3 TEST".to_string(),
            chips: vec![
                CrtChip {
                    chip_type: 0,
                    bank: 0,
                    load_address: 0x8000,
                    data: bank0,
                },
                CrtChip {
                    chip_type: 0,
                    bank: 1,
                    load_address: 0x8000,
                    data: bank1,
                },
            ],
        }
    }

    #[test]
    fn crt_bank_picker_preselects_boot_view_for_easyflash_and_ar3() {
        let ef_header = make_easyflash_header();
        let ef_views = build_cartridge_views(&ef_header);
        assert!(ef_views[0].is_boot_view, "EasyFlash view 0 must be boot");
        let ef_dialog =
            CrtBankPickerDialog::new(ef_header, ef_views, PathBuf::from("easyflash.crt"));
        assert_eq!(ef_dialog.selected_index(), 0);

        let ar3_header = make_ar3_header();
        let ar3_views = build_cartridge_views(&ar3_header);
        assert!(ar3_views[1].is_boot_view, "AR3 view 1 must be boot");
        let ar3_dialog = CrtBankPickerDialog::new(ar3_header, ar3_views, PathBuf::from("ar3.crt"));
        assert_eq!(ar3_dialog.selected_index(), 1);
    }

    #[test]
    fn crt_bank_picker_renders_columns_range_boot_marker_and_entry() {
        let ef_header = make_easyflash_header();
        let ef_views = build_cartridge_views(&ef_header);
        let dialog =
            CrtBankPickerDialog::new(ef_header, ef_views, PathBuf::from("easyflash_game.crt"));
        let app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        let backend = TestBackend::new(100, 20);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| {
                dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing EasyFlash CrtBankPickerDialog should succeed");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Bank"));
        assert!(rendered.contains("Region"));
        assert!(rendered.contains("Range"));
        assert!(rendered.contains("Size"));
        assert!(rendered.contains("Entry"));
        assert!(rendered.contains("Entropy"));
        assert!(rendered.contains("ROMH (Ultimax Boot)"));
        assert!(rendered.contains("$E000-$FFFF"));
        assert!(rendered.contains("$E100"));
        assert!(rendered.contains("[Boot]"));
        assert!(rendered.contains("---"));

        let ar3_header = make_ar3_header();
        let ar3_views = build_cartridge_views(&ar3_header);
        let ar3_dialog = CrtBankPickerDialog::new(ar3_header, ar3_views, PathBuf::from("ar3.crt"));
        terminal
            .draw(|f| {
                ar3_dialog.render(f, f.area(), &app_state, &mut ui_state);
            })
            .expect("drawing AR3 CrtBankPickerDialog should succeed");

        let ar3_rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(ar3_rendered.contains("Bank 01"));
        assert!(ar3_rendered.contains("$8009"));
        assert!(ar3_rendered.contains("[Boot]"));
    }

    #[test]
    fn crt_bank_picker_enter_calls_load_cartridge_view_and_opens_import_dialog() {
        let ef_header = make_easyflash_header();
        let ef_views = build_cartridge_views(&ef_header);
        let path = PathBuf::from("easyflash_game.crt");
        let mut dialog = CrtBankPickerDialog::new(ef_header, ef_views, path.clone());
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        assert_eq!(dialog.selected_index(), 0);
        let outcome = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(outcome, WidgetResult::Close);
        assert_eq!(app_state.origin(), Addr(0xE000));
        assert_eq!(app_state.import_profile, ImportProfile::C64Ultimax);
        assert_eq!(app_state.settings.system, System::C64);
        assert_eq!(app_state.file_path.as_ref(), Some(&path));

        let import_dialog = ui_state
            .active_dialog
            .take()
            .expect("restore_session must push ImportContextDialog after loading CRT view");
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");
        terminal
            .draw(|f| import_dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("rendering pushed ImportContextDialog should succeed");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(rendered.contains("Format: < C64 Ultimax >"));
        assert!(rendered.contains("Origin Address: $E000"));
        assert!(rendered.contains("Entry Point Address: $E100"));
        assert!(rendered.contains("[i] Ultimax: RESET=$E100 (NMI=$E200, IRQ=$E300)"));
    }

    #[test]
    fn crt_bank_picker_non_c64_vic20_c128_plus4_views_fit_and_load() {
        // 1. VIC-20 disjoint ($6000 + $A000 A0CBM)
        let block3 = vec![0xEA; 0x2000];
        let mut block5 = vec![0xEA; 0x2000];
        block5[0..2].copy_from_slice(&0xA009_u16.to_le_bytes());
        block5[2..4].copy_from_slice(&0xB48D_u16.to_le_bytes());
        block5[4..9].copy_from_slice(b"\x41\x30\xC3\xC2\xCD");
        block5[9] = 0x60;

        let vic_header = CrtHeader {
            machine: CrtMachine::Vic20,
            version: 0x0200,
            hardware_type: 0, // Generic Cart
            exrom: 0,
            game: 0,
            subtype: 0,
            name: "VIC20 DISJOINT".to_string(),
            chips: vec![
                CrtChip {
                    chip_type: 0,
                    bank: 0,
                    load_address: 0x6000,
                    data: block3,
                },
                CrtChip {
                    chip_type: 0,
                    bank: 0,
                    load_address: 0xA000,
                    data: block5,
                },
            ],
        };
        let vic_views = build_cartridge_views(&vic_header);
        assert_eq!(vic_views.len(), 2);
        assert!(
            vic_views.iter().all(|v| v.label.chars().count() <= 32),
            "all VIC-20 labels must fit within 32-char Region column"
        );
        let mut vic_dialog =
            CrtBankPickerDialog::new(vic_header, vic_views, PathBuf::from("vic_16k.crt"));
        assert_eq!(vic_dialog.selected_index(), 1);

        let mut vic_app = AppState::new();
        let mut vic_ui = UIState::new(Theme::default());
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).expect("create test terminal");
        terminal
            .draw(|f| vic_dialog.render(f, f.area(), &vic_app, &mut vic_ui))
            .expect("render VIC-20 CrtBankPickerDialog");
        let vic_rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(vic_rendered.contains("Select Bank from vic_16k.crt [Generic Cartridge ROM]"));
        assert!(vic_rendered.contains("Block 3 ($6000)"));
        assert!(vic_rendered.contains("Block 5 (A0CBM Boot)"));
        assert!(vic_rendered.contains("$A000-$BFFF"));
        assert!(vic_rendered.contains("$A009"));
        assert!(vic_rendered.contains("[Boot]"));

        assert_eq!(
            vic_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut vic_app,
                &mut vic_ui,
            ),
            WidgetResult::Close
        );
        assert_eq!(vic_app.settings.system, System::Vic20);
        assert_eq!(vic_app.import_profile, ImportProfile::Vic20A0Cbm);
        assert_eq!(vic_app.origin(), Addr(0xA000));
        assert_eq!(vic_app.entry_point, Some(Addr(0xA009)));
        assert!(vic_ui.active_dialog.is_some());

        // 2. C128 32K multi-bank (Magic Desk 128, ID 4)
        let mut c128_bank0_lo = vec![0xEA; 0x4000];
        c128_bank0_lo[0..3].copy_from_slice(&[0x4C, 0x0A, 0x80]);
        c128_bank0_lo[3..6].copy_from_slice(&[0x60, 0xEA, 0xEA]);
        c128_bank0_lo[6] = 0x01;
        c128_bank0_lo[7..10].copy_from_slice(b"CBM");
        let c128_hi = vec![0xAA; 0x4000];
        let c128_bank1_lo = vec![0x55; 0x4000];

        let c128_header = CrtHeader {
            machine: CrtMachine::C128,
            version: 0x0200,
            hardware_type: 4, // Magic Desk 128
            exrom: 0,
            game: 0,
            subtype: 0,
            name: "C128 32K MULTI".to_string(),
            chips: vec![
                CrtChip {
                    chip_type: 0,
                    bank: 0,
                    load_address: 0x8000,
                    data: c128_bank0_lo,
                },
                CrtChip {
                    chip_type: 0,
                    bank: 0,
                    load_address: 0xC000,
                    data: c128_hi.clone(),
                },
                CrtChip {
                    chip_type: 0,
                    bank: 1,
                    load_address: 0x8000,
                    data: c128_bank1_lo,
                },
                CrtChip {
                    chip_type: 0,
                    bank: 1,
                    load_address: 0xC000,
                    data: c128_hi,
                },
            ],
        };
        let c128_views = build_cartridge_views(&c128_header);
        assert_eq!(c128_views.len(), 2);
        assert!(
            c128_views.iter().all(|v| v.label.chars().count() <= 32),
            "all C128 labels must fit within 32-char Region column"
        );
        let mut c128_dialog =
            CrtBankPickerDialog::new(c128_header, c128_views, PathBuf::from("c128_32k.crt"));
        assert_eq!(c128_dialog.selected_index(), 0);

        let mut c128_app = AppState::new();
        let mut c128_ui = UIState::new(Theme::default());
        terminal
            .draw(|f| c128_dialog.render(f, f.area(), &c128_app, &mut c128_ui))
            .expect("render C128 CrtBankPickerDialog");
        let c128_rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(c128_rendered.contains("Select Bank from c128_32k.crt [Magic Desk 128]"));
        assert!(c128_rendered.contains("ROML+ROMH (32K Function ROM)"));
        assert!(c128_rendered.contains("$8000-$FFFF"));
        assert!(c128_rendered.contains("[Boot]"));

        assert_eq!(
            c128_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut c128_app,
                &mut c128_ui,
            ),
            WidgetResult::Close
        );
        assert_eq!(c128_app.settings.system, System::C128);
        assert_eq!(c128_app.import_profile, ImportProfile::C128FunctionRom);
        assert_eq!(c128_app.origin(), Addr(0x8000));
        assert_eq!(c128_app.raw_data.len(), 0x8000);
        assert!(c128_ui.active_dialog.is_some());

        // 3. Plus/4 Generic C1 (32K merged) + C2 (16K)
        let mut p4_c1lo = vec![0xEA; 0x4000];
        p4_c1lo[0..3].copy_from_slice(&[0x4C, 0x0A, 0x80]);
        p4_c1lo[3..6].copy_from_slice(&[0x4C, 0x20, 0x80]);
        p4_c1lo[6] = 0x02;
        p4_c1lo[7..10].copy_from_slice(b"CBM");
        let p4_c1hi = vec![0xAA; 0x4000];
        let p4_c2lo = vec![0x55; 0x4000];

        let p4_header = CrtHeader {
            machine: CrtMachine::Plus4,
            version: 0x0200,
            hardware_type: 0, // Generic Cartridge ROM
            exrom: 0,
            game: 0,
            subtype: 0,
            name: "PLUS4 C1 C2".to_string(),
            chips: vec![
                CrtChip {
                    chip_type: 0,
                    bank: 0,
                    load_address: 0x8000,
                    data: p4_c1lo,
                },
                CrtChip {
                    chip_type: 0,
                    bank: 0,
                    load_address: 0xC000,
                    data: p4_c1hi,
                },
                CrtChip {
                    chip_type: 0,
                    bank: 1,
                    load_address: 0x8000,
                    data: p4_c2lo,
                },
            ],
        };
        let p4_views = build_cartridge_views(&p4_header);
        assert_eq!(p4_views.len(), 2);
        assert!(
            p4_views.iter().all(|v| v.label.chars().count() <= 32),
            "all Plus/4 labels must fit within 32-char Region column"
        );
        let mut p4_dialog =
            CrtBankPickerDialog::new(p4_header, p4_views, PathBuf::from("plus4_c1_c2.crt"));
        assert_eq!(p4_dialog.selected_index(), 0);

        let mut p4_app = AppState::new();
        let mut p4_ui = UIState::new(Theme::default());
        terminal
            .draw(|f| p4_dialog.render(f, f.area(), &p4_app, &mut p4_ui))
            .expect("render Plus/4 CrtBankPickerDialog");
        let p4_rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(p4_rendered.contains("Select Bank from plus4_c1_c2.crt [Generic Cartridge ROM]"));
        assert!(p4_rendered.contains("C1LO+C1HI (32K)"));
        assert!(p4_rendered.contains("C2LO"));
        assert!(p4_rendered.contains("$8000-$FFFF"));
        assert!(p4_rendered.contains("[Boot]"));

        assert_eq!(
            p4_dialog.handle_input(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &mut p4_app,
                &mut p4_ui,
            ),
            WidgetResult::Close
        );
        assert_eq!(p4_app.settings.system, System::Plus4);
        assert_eq!(p4_app.import_profile, ImportProfile::Plus4Cartridge);
        assert_eq!(p4_app.origin(), Addr(0x8000));
        assert_eq!(p4_app.raw_data.len(), 0x8000);
        assert!(p4_ui.active_dialog.is_some());

        // Test Home/End and double-click loading row 1 via mouse.
        p4_dialog.handle_input(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            &mut p4_app,
            &mut p4_ui,
        );
        assert_eq!(p4_dialog.selected_index(), 1);
        p4_dialog.handle_input(
            KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
            &mut p4_app,
            &mut p4_ui,
        );
        assert_eq!(p4_dialog.selected_index(), 0);

        let list_area = p4_dialog.list_area.get();
        let click_row2 = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: list_area.x + 2,
            row: list_area.y + 1,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            p4_dialog.handle_mouse(click_row2, &mut p4_app, &mut p4_ui),
            WidgetResult::Handled
        );
        assert_eq!(p4_dialog.selected_index(), 1);
        assert_eq!(
            p4_dialog.handle_mouse(click_row2, &mut p4_app, &mut p4_ui),
            WidgetResult::Close
        );
    }
}
