//! Modal dialog (`Ctrl+Shift+B` / `Alt+B`) for browsing, jumping to, and deleting bookmarks.

use crate::state::actions::AppAction;
use crate::state::{Addr, AppState, ExternalSpace, Location};
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Clear, List, ListItem, Paragraph};

struct BookmarkEntry<'app> {
    location: Location,
    address: Addr,
    name: &'app str,
}

/// Collects all addressable bookmarked locations sorted deterministically by annotation order.
#[must_use]
fn collect_bookmarks(app_state: &AppState) -> Vec<BookmarkEntry<'_>> {
    app_state
        .annotations
        .iter()
        .filter_map(|(loc, entry)| {
            entry.bookmark.as_deref().and_then(|name| {
                app_state
                    .location_to_addr(loc)
                    .map(|address| BookmarkEntry {
                        location: loc,
                        address,
                        name,
                    })
            })
        })
        .collect()
}

/// Modal dialog listing all bookmarked addresses for quick navigation or removal.
pub struct BookmarksDialog;

impl BookmarksDialog {
    /// Creates a new [`BookmarksDialog`].
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl Default for BookmarksDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for BookmarksDialog {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        let theme = &ui_state.theme;
        let block = widget::create_dialog_block(" Bookmarks ", theme);

        let area = utils::centered_rect_adaptive(50, 40, 50, 20, area);

        ui_state.active_dialog_area = area;
        f.render_widget(Clear, area);
        f.render_widget(block.clone(), area);

        let inner = block.inner(area);

        let bookmarks = collect_bookmarks(app_state);

        if bookmarks.is_empty() {
            let p = Paragraph::new("No bookmarks set.\nPress Ctrl+B to toggle bookmark.")
                .style(Style::default().fg(theme.menu_disabled_fg))
                .alignment(Alignment::Center);

            // Vertical center the text
            let v_layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Fill(1),
                    Constraint::Length(2),
                    Constraint::Fill(1),
                ])
                .split(inner);
            f.render_widget(p, v_layout[1]);
        } else {
            let items: Vec<ListItem> = bookmarks
                .iter()
                .map(|entry| {
                    let loc = &entry.location;
                    let addr = &entry.address;
                    let name = entry.name;
                    let label = if let Some(labels) = app_state.labels.get(loc)
                        && let Some(first) = labels.first()
                    {
                        format!(" ({})", first.name)
                    } else {
                        String::new()
                    };

                    let display_name = if name.is_empty() { "Bookmark" } else { name };
                    let space_tag = match loc {
                        Location::Offset(off) => {
                            if let Some(region) = app_state.address_map.region_at_offset(*off) {
                                format!(" [R{}]", region.id.0)
                            } else if app_state
                                .address_map
                                .all_offset_candidates_for_addr(*addr, app_state.raw_data.len())
                                .len()
                                > 1
                            {
                                " [Base]".to_string()
                            } else {
                                String::new()
                            }
                        }
                        Location::External {
                            space: ExternalSpace::Isolated(rid),
                            ..
                        } => format!(" [R{} ext]", rid.0),
                        Location::External {
                            space: ExternalSpace::Base,
                            ..
                        } => String::new(),
                    };

                    ListItem::new(format!("${addr:04X}{space_tag} - {display_name}{label}"))
                })
                .collect();

            let list = List::new(items)
                .highlight_style(
                    Style::default()
                        .bg(theme.menu_selected_bg)
                        .fg(theme.menu_selected_fg)
                        .add_modifier(Modifier::BOLD),
                )
                .highlight_symbol("> ");

            f.render_stateful_widget(list, inner, &mut ui_state.bookmarks_list_state);
        }
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        app_state: &mut AppState,
        ui_state: &mut UIState,
    ) -> WidgetResult {
        let bookmarks: Vec<(Location, Addr)> = collect_bookmarks(app_state)
            .into_iter()
            .map(|entry| (entry.location, entry.address))
            .collect();

        match key.code {
            KeyCode::Esc => {
                ui_state.set_status_message("Ready");
                WidgetResult::Close
            }
            KeyCode::Down => {
                if !bookmarks.is_empty() {
                    let i = match ui_state.bookmarks_list_state.selected() {
                        Some(i) => {
                            if i >= bookmarks.len() - 1 {
                                0
                            } else {
                                i + 1
                            }
                        }
                        None => 0,
                    };
                    ui_state.bookmarks_list_state.select(Some(i));
                }
                WidgetResult::Handled
            }
            KeyCode::Up => {
                if !bookmarks.is_empty() {
                    let i = match ui_state.bookmarks_list_state.selected() {
                        Some(i) => {
                            if i == 0 {
                                bookmarks.len() - 1
                            } else {
                                i - 1
                            }
                        }
                        None => 0,
                    };
                    ui_state.bookmarks_list_state.select(Some(i));
                }
                WidgetResult::Handled
            }
            KeyCode::Enter => {
                if let Some(i) = ui_state.bookmarks_list_state.selected() {
                    if let Some(&(loc, _)) = bookmarks.get(i) {
                        WidgetResult::Action(AppAction::JumpToLocation(loc))
                    } else {
                        WidgetResult::Handled
                    }
                } else {
                    WidgetResult::Handled
                }
            }
            KeyCode::Delete | KeyCode::Backspace => {
                // Allow deleting bookmark from list
                if let Some(i) = ui_state.bookmarks_list_state.selected()
                    && let Some(&(loc, addr)) = bookmarks.get(i)
                {
                    app_state.set_bookmark_at(loc, None);

                    // Adjust selection
                    let bookmarks_len = bookmarks.len().saturating_sub(1);
                    if i >= bookmarks_len && bookmarks_len > 0 {
                        ui_state
                            .bookmarks_list_state
                            .select(Some(bookmarks_len - 1));
                    } else if bookmarks_len == 0 {
                        ui_state.bookmarks_list_state.select(None);
                    }

                    ui_state.set_status_message(format!("Bookmark at ${addr:04X} removed"));
                }
                WidgetResult::Handled
            }
            _ => WidgetResult::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AddressRegion, RegionId, RegionKind};
    use crate::theme::Theme;
    use crossterm::event::KeyModifiers;

    #[test]
    fn test_bookmarks_dialog_delete_pushes_undoable_command() {
        let mut app_state = AppState::new();
        let addr = Addr(0x1000);
        app_state.set_bookmark(addr, Some("Entry".to_string()));

        let mut ui_state = UIState::new(Theme::default());
        ui_state.bookmarks_list_state.select(Some(0));
        let mut dialog = BookmarksDialog::new();

        let res = dialog.handle_input(
            KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Handled);
        assert!(
            app_state
                .annotations
                .get(Location::external_base(addr))
                .and_then(|e| e.bookmark.as_ref())
                .is_none()
        );

        let undo_msg = app_state.undo_last_command();
        assert_eq!(undo_msg, "Undone: Remove Bookmark");
        assert_eq!(
            app_state
                .annotations
                .get(Location::external_base(addr))
                .and_then(|e| e.bookmark.as_deref()),
            Some("Entry")
        );
    }

    #[test]
    fn test_bookmarks_dialog_delete_clamps_selection_ignoring_non_addressable_bookmarks() {
        let mut app_state = AppState::new();
        app_state
            .load_binary(Addr(0x0800), vec![0xEA; 12])
            .expect("load fixture");
        app_state
            .create_add_region_command(AddressRegion {
                id: RegionId(1),
                file_start: 4,
                file_end: 8,
                kind: RegionKind::NonAddressable,
                name: None,
                pre_label: None,
                disallow_inward: false,
                disallow_outward: false,
            })
            .expect("add NonAddressable R1")
            .apply(&mut app_state);
        // Non-addressable bookmark is omitted from `collect_bookmarks`.
        app_state.set_bookmark_at(Location::Offset(4), Some("NA_BM".to_string()));
        app_state.set_bookmark_at(Location::Offset(0), Some("BM1".to_string()));
        app_state.set_bookmark_at(Location::Offset(2), Some("BM2".to_string()));

        let mut ui_state = UIState::new(Theme::default());
        ui_state.bookmarks_list_state.select(Some(1));
        let mut dialog = BookmarksDialog::new();

        let res = dialog.handle_input(
            KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(res, WidgetResult::Handled);
        assert_eq!(
            ui_state.bookmarks_list_state.selected(),
            Some(0),
            "selection must clamp to visible bookmark count (1) - 1 = 0, not include NonAddressable"
        );
    }

    #[test]
    fn test_bookmarks_dialog_renders_overlay_badges_for_colliding_addresses() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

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
        app_state.set_bookmark_at(Location::Offset(0), Some("base_bm".to_string()));
        app_state.set_bookmark_at(Location::Offset(8), Some("ovl_bm".to_string()));

        let mut ui_state = UIState::new(Theme::default());
        let dialog = BookmarksDialog::new();
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).expect("terminal");
        terminal
            .draw(|f| dialog.render(f, Rect::new(0, 0, 60, 12), &app_state, &mut ui_state))
            .expect("draw bookmarks");

        let buf = terminal.backend().buffer();
        let mut screen = String::new();
        for y in 0..12 {
            for x in 0..60 {
                screen.push_str(buf[(x, y)].symbol());
            }
            screen.push('\n');
        }
        assert!(screen.contains("$0800 [Base] - base_bm"), "{screen}");
        assert!(screen.contains("$0800 [R1] - ovl_bm"), "{screen}");
    }
}
