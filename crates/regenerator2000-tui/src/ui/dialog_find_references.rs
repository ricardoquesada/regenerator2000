//! Interactive TUI modal dialog for inspecting and navigating incoming typed cross-references.
//!
//! [`FindReferencesDialog`] (`Ctrl+X`) lists incoming [`XRef`] entries for a target [`Addr`] with
//! 5-character [`XRefKind::badge`](crate::state::XRefKind::badge) prefixes (`[R]  `, `[W]  `,
//! `[R/W]`, `[C]  `, `[J]  `, `[O]  `). Press `Enter` to jump to the selected source address.

use crate::state::actions::AppAction;
use crate::state::{Addr, AppState, Location, XRef};
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, List, ListItem, ListState};
use regenerator2000_core::event::FindReferencesTarget;
use std::borrow::Cow;
use std::fmt::Write as _;

/// Modal dialog that displays incoming typed cross-references ([`XRef`]) for a target [`Location`]
/// or region pre-label.
pub struct FindReferencesDialog {
    /// Target memory [`Addr`] for the cross-reference query.
    pub target_address: Addr,
    /// Optional explicit title override (for region-scoped `Location::Offset` and `PreLabel` references).
    pub custom_title: Option<String>,
    /// Incoming [`XRef`] entries sorted and deduplicated by `(from, from_offset, kind)`.
    pub references: Vec<XRef>,
    /// Index of the selected entry in [`Self::references`].
    pub selected_index: usize,
    /// Formatted display rows (`"$xxxx: [B]   MNEMONIC OPERAND"`) for [`Self::references`].
    pub list_items: Vec<String>,
}

impl FindReferencesDialog {
    /// Creates a [`FindReferencesDialog`] for `target_address` and `target` with sorted and
    /// deduplicated [`XRef`] entries from [`AppState::cross_refs`] or [`AppState::pre_label_xrefs`].
    ///
    /// This constructor formats each entry with a 5-character left-aligned access badge
    /// (`format!("${ref_addr:04X}: {badge:<5}")`). Instruction mnemonics align in a single
    /// column across 3-character (`[R]`, `[W]`, `[C]`, `[J]`, `[O]`) and 5-character (`[R/W]`) badges.
    #[must_use]
    pub fn new(app_state: &AppState, target_address: Addr, target: FindReferencesTarget) -> Self {
        let (mut refs, custom_title) = match target {
            FindReferencesTarget::Location(loc) => {
                let title = match loc {
                    Location::Offset(off) => app_state.address_map.region_at_offset(off).map(|r| {
                        format!(" References to ${:04X} [R{}] ", target_address.0, r.id.0)
                    }),
                    Location::External { .. } => None,
                };
                (
                    app_state.cross_refs.get(&loc).cloned().unwrap_or_default(),
                    title,
                )
            }
            FindReferencesTarget::PreLabel(rid) => {
                let title = app_state
                    .address_map
                    .region_by_id(rid)
                    .and_then(|r| r.pre_label.as_ref())
                    .map(|lbl| format!(" References to {lbl} (${:04X}) ", target_address.0));
                (
                    app_state
                        .pre_label_xrefs
                        .get(&rid)
                        .cloned()
                        .unwrap_or_default(),
                    title,
                )
            }
        };
        // Sort references for consistent display by (from, from_offset, kind)
        refs.sort_unstable();
        refs.dedup();

        let mut list_items = Vec::new();

        if refs.is_empty() {
            list_items.push("No references found".to_string());
        } else {
            // Show typed `[R]`/`[W]`/`[R/W]`/`[C]`/`[J]`/`[O]` badges here and in MCP tools.
            // Inline side comments keep `"x-ref: $xxxx, $yyyy"` because the TUI and IR navigation
            // parsers split on `", "` and parse bare hex addresses.
            for xref in &refs {
                let ref_addr = xref.from;
                let badge = xref.kind.badge();
                let space_tag = if let Some(r) = xref
                    .from_offset
                    .and_then(|off| app_state.address_map.region_at_offset(off))
                {
                    format!(" [R{}]", r.id.0)
                } else if xref.from_offset.is_some()
                    && app_state
                        .address_map
                        .all_offset_candidates_for_addr(ref_addr, app_state.raw_data.len())
                        .len()
                        > 1
                {
                    " [Base]".to_string()
                } else {
                    String::new()
                };
                let mut text = format!("${ref_addr:04X}{space_tag}: {badge:<5}");

                // Find line by exact offset first (when available), then fall back to address.
                let exact_idx = xref
                    .from_offset
                    .and_then(|off| app_state.line_index_containing_offset(off));
                if let Some(idx) = exact_idx.or_else(|| app_state.line_index_for_address(ref_addr))
                {
                    if let Some(line) = app_state.disassembly.get(idx) {
                        if !line.bytes.is_empty() {
                            let _ = write!(text, " {} {}", line.mnemonic, line.operand);
                        } else {
                            let _ = write!(
                                text,
                                " {} ${:04X} (Inside Block)",
                                line.mnemonic, line.address
                            );
                        }
                    }
                } else if let Some(idx) = app_state.line_index_containing_address(ref_addr)
                    && let Some(line) = app_state.disassembly.get(idx)
                {
                    let _ = write!(
                        text,
                        " {} ${:04X} (Inside Block)",
                        line.mnemonic, line.address
                    );
                }
                list_items.push(text);
            }
        }

        Self {
            target_address,
            custom_title,
            references: refs,
            selected_index: 0,
            list_items,
        }
    }

    /// Advances the selection to the next cross-reference entry, wrapping around to index `0`.
    pub fn next(&mut self) {
        if !self.references.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.references.len();
        }
    }

    /// Moves the selection to the previous cross-reference entry, wrapping around to the last entry.
    pub fn previous(&mut self) {
        if !self.references.is_empty() {
            if self.selected_index == 0 {
                self.selected_index = self.references.len() - 1;
            } else {
                self.selected_index -= 1;
            }
        }
    }
}

impl Widget for FindReferencesDialog {
    fn render(&self, f: &mut Frame, area: Rect, _app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let title = self.custom_title.as_deref().map_or_else(
            || Cow::Owned(format!(" References to ${:04X} ", self.target_address)),
            Cow::Borrowed,
        );
        let block = widget::create_dialog_block(&title, theme);

        let area = utils::centered_rect_adaptive(60, 50, 50, 14, area);
        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);

        let items: Vec<ListItem> = self
            .list_items
            .iter()
            .map(|t| ListItem::new(t.clone()))
            .collect();

        let list = List::new(items)
            .block(block)
            .highlight_style(
                Style::default()
                    .bg(theme.menu_selected_bg)
                    .fg(theme.menu_selected_fg)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol(">> ");

        let mut state = ListState::default();
        state.select(Some(self.selected_index));

        f.render_stateful_widget(list, area, &mut state);
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        _app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Down | KeyCode::Char('j') if key.modifiers.is_empty() => {
                self.next();
                WidgetResult::Handled
            }
            KeyCode::Up | KeyCode::Char('k') if key.modifiers.is_empty() => {
                self.previous();
                WidgetResult::Handled
            }
            KeyCode::Enter => {
                if let Some(xref) = self.references.get(self.selected_index) {
                    if let Some(from_off) = xref.from_offset {
                        WidgetResult::Action(AppAction::JumpToLocation(Location::Offset(from_off)))
                    } else {
                        WidgetResult::Action(AppAction::NavigateToAddress(xref.from))
                    }
                } else {
                    WidgetResult::Close
                }
            }
            _ => WidgetResult::Handled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Location, XRefKind};
    use crate::theme::Theme;
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn test_find_references_dialog_sorts_and_stores_typed_xrefs() {
        let mut app_state = AppState::new();
        let target = Addr(0xD020);
        app_state.cross_refs.insert(
            Location::external_base(target),
            vec![
                XRef::new(Addr(0x1010), XRefKind::Write),
                XRef::new(Addr(0x1000), XRefKind::Write),
                XRef::new(Addr(0x1000), XRefKind::Read),
            ],
        );

        let mut dialog = FindReferencesDialog::new(
            &app_state,
            target,
            FindReferencesTarget::Location(Location::external_base(target)),
        );
        assert_eq!(
            dialog.references,
            vec![
                XRef::new(Addr(0x1000), XRefKind::Read),
                XRef::new(Addr(0x1000), XRefKind::Write),
                XRef::new(Addr(0x1010), XRefKind::Write),
            ]
        );

        let mut ui_state = UIState::new(Theme::default());
        let res = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            res,
            WidgetResult::Action(AppAction::NavigateToAddress(Addr(0x1000)))
        );

        dialog.next();
        dialog.next();
        let res2 = dialog.handle_input(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            res2,
            WidgetResult::Action(AppAction::NavigateToAddress(Addr(0x1010)))
        );
    }

    #[test]
    fn test_find_references_dialog_renders_typed_badges() {
        let mut app_state = AppState::new();
        let target = Addr(0x2000);
        app_state.cross_refs.insert(
            Location::external_base(target),
            vec![
                XRef::new(Addr(0x1000), XRefKind::Read),
                XRef::new(Addr(0x1003), XRefKind::Write),
                XRef::new(Addr(0x1006), XRefKind::ReadModifyWrite),
                XRef::new(Addr(0x1009), XRefKind::Call),
                XRef::new(Addr(0x100C), XRefKind::Jump),
                XRef::new(Addr(0x100F), XRefKind::Offset),
            ],
        );

        let dialog = FindReferencesDialog::new(
            &app_state,
            target,
            FindReferencesTarget::Location(Location::external_base(target)),
        );
        let mut ui_state = UIState::new(Theme::default());
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");

        terminal
            .draw(|f| {
                let area = f.area();
                dialog.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing FindReferencesDialog should succeed");

        let buffer = terminal.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                rendered.push_str(buffer[(x, y)].symbol());
            }
            rendered.push('\n');
        }

        for expected_badge in ["[R]", "[W]", "[R/W]", "[C]", "[J]", "[O]"] {
            assert!(
                rendered.contains(expected_badge),
                "Expected rendered FindReferencesDialog to contain badge {expected_badge}, got:\n{rendered}"
            );
        }
    }

    #[test]
    fn test_find_references_dialog_renders_overlay_badges_for_colliding_sources_and_title() {
        use crate::state::{AddressRegion, RegionId, RegionKind};

        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 16])
            .expect("load fixture");
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 8,
                file_end: 16,
                kind: RegionKind::Relocated {
                    runtime_origin: Addr(0x0800),
                },
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add R1 @ $0800")
            .apply(&mut app_state);

        app_state.cross_refs.insert(
            Location::Offset(8),
            vec![
                XRef::new_with_offset(Addr(0x0800), 0, XRefKind::Jump),
                XRef::new_with_offset(Addr(0x0800), 10, XRefKind::Call),
            ],
        );

        let dialog = FindReferencesDialog::new(
            &app_state,
            Addr(0x0800),
            FindReferencesTarget::Location(Location::Offset(8)),
        );
        assert_eq!(
            dialog.custom_title.as_deref(),
            Some(" References to $0800 [R1] ")
        );
        assert!(
            dialog.list_items[0].starts_with("$0800 [Base]: [J]"),
            "unexpected first item: '{}'",
            dialog.list_items[0]
        );
        assert!(
            dialog.list_items[1].starts_with("$0800 [R1]: [C]"),
            "unexpected second item: '{}'",
            dialog.list_items[1]
        );
    }
}
