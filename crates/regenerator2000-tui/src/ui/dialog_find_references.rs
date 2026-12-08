//! Interactive TUI modal dialog for inspecting and navigating incoming typed cross-references.
//!
//! [`FindReferencesDialog`] (`Ctrl+X`) lists incoming [`XRef`] entries for a target [`Addr`] with
//! 5-character [`XRefKind::badge`](crate::state::XRefKind::badge) prefixes (`[R]  `, `[W]  `,
//! `[R/W]`, `[C]  `, `[J]  `, `[O]  `). Press `Enter` to jump to the selected source address.

use crate::state::actions::AppAction;
use crate::state::{Addr, AppState, Location, XRef, XRefKind};
use crate::ui::widget::{self, Widget, WidgetResult};
use crate::ui_state::UIState;
use crate::utils;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, ListItem, ListState, Paragraph};
use regenerator2000_core::event::FindReferencesTarget;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::fmt::Write as _;

/// Access-type filter active in [`FindReferencesDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum XRefFilter {
    /// Show all incoming cross-references.
    #[default]
    All,
    /// Show memory reads (`[R]` and `[R/W]`).
    Read,
    /// Show memory writes (`[W]` and `[R/W]`).
    Write,
    /// Show subroutine calls (`[C]`).
    Call,
    /// Show jumps and branches (`[J]`).
    Jump,
    /// Show immediate/offset references (`[O]`).
    Offset,
}

impl XRefFilter {
    const ALL_FILTERS: [Self; 6] = [
        Self::All,
        Self::Read,
        Self::Write,
        Self::Call,
        Self::Jump,
        Self::Offset,
    ];

    /// Advances to the next filter pill, wrapping around.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Read,
            Self::Read => Self::Write,
            Self::Write => Self::Call,
            Self::Call => Self::Jump,
            Self::Jump => Self::Offset,
            Self::Offset => Self::All,
        }
    }

    /// Moves to the previous filter pill, wrapping around.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::All => Self::Offset,
            Self::Read => Self::All,
            Self::Write => Self::Read,
            Self::Call => Self::Write,
            Self::Jump => Self::Call,
            Self::Offset => Self::Jump,
        }
    }

    /// Short display label for this filter pill.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Read => "Read",
            Self::Write => "Write",
            Self::Call => "Call",
            Self::Jump => "Jump",
            Self::Offset => "Offset",
        }
    }

    /// Returns `true` when `kind` matches this filter.
    #[must_use]
    pub const fn matches(self, kind: XRefKind) -> bool {
        match self {
            Self::All => true,
            Self::Read => matches!(kind, XRefKind::Read | XRefKind::ReadModifyWrite),
            Self::Write => matches!(kind, XRefKind::Write | XRefKind::ReadModifyWrite),
            Self::Call => matches!(kind, XRefKind::Call),
            Self::Jump => matches!(kind, XRefKind::Jump),
            Self::Offset => matches!(kind, XRefKind::Offset),
        }
    }
}

/// Modal dialog that displays incoming typed cross-references ([`XRef`]) for a target [`Location`]
/// or region pre-label.
pub struct FindReferencesDialog {
    /// Target memory [`Addr`] for the cross-reference query.
    pub target_address: Addr,
    /// Optional explicit title override (for region-scoped `Location::Offset` and `PreLabel` references).
    pub custom_title: Option<String>,
    all_references: Vec<XRef>,
    all_list_items: Vec<String>,
    /// Filtered incoming [`XRef`] entries sorted and deduplicated by `(from, from_offset, kind)`.
    pub references: Vec<XRef>,
    /// Index of the selected entry in [`Self::references`].
    pub selected_index: usize,
    /// Formatted display rows (`"$xxxx: [B]   MNEMONIC OPERAND"`) for [`Self::references`].
    pub list_items: Vec<String>,
    /// Active access-type filter.
    pub filter: XRefFilter,
    dialog_area: Cell<Rect>,
    list_area: Cell<Rect>,
    list_state: RefCell<ListState>,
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

        let mut all_list_items = Vec::with_capacity(refs.len());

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
            if let Some(idx) = exact_idx.or_else(|| app_state.line_index_for_address(ref_addr)) {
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
            all_list_items.push(text);
        }

        let mut dialog = Self {
            target_address,
            custom_title,
            all_references: refs,
            all_list_items,
            references: Vec::new(),
            selected_index: 0,
            list_items: Vec::new(),
            filter: XRefFilter::All,
            dialog_area: Cell::new(Rect::default()),
            list_area: Cell::new(Rect::default()),
            list_state: RefCell::new(ListState::default()),
        };
        dialog.apply_filter();
        dialog
    }

    fn apply_filter(&mut self) {
        self.references.clear();
        self.list_items.clear();
        for (xref, item) in self.all_references.iter().zip(&self.all_list_items) {
            if self.filter.matches(xref.kind) {
                self.references.push(*xref);
                self.list_items.push(item.clone());
            }
        }
        if self.all_references.is_empty() {
            self.list_items.push("No references found".to_string());
        } else if self.references.is_empty() {
            self.list_items
                .push("No matching references for active filter".to_string());
        }
        self.selected_index = 0;
    }

    fn action_for_xref(xref: &XRef) -> AppAction {
        if let Some(from_off) = xref.from_offset {
            AppAction::JumpToLocation(Location::Offset(from_off))
        } else {
            AppAction::NavigateToAddress(xref.from)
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

        let area = utils::centered_rect_adaptive(64, 70, 50, 14, area);
        ui_state.active_dialog_area = area;
        self.dialog_area.set(area);
        f.render_widget(Clear, area);

        let inner = block.inner(area);
        f.render_widget(block, area);

        let layout = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner);

        let mut filter_spans = Vec::with_capacity(XRefFilter::ALL_FILTERS.len() * 2 + 2);
        filter_spans.push(Span::raw(" "));
        for (idx, pill) in XRefFilter::ALL_FILTERS.iter().enumerate() {
            if idx > 0 {
                filter_spans.push(Span::raw(" "));
            }
            if *pill == self.filter {
                filter_spans.push(Span::styled(
                    format!("[{}]", pill.label()),
                    Style::default()
                        .bg(theme.menu_selected_bg)
                        .fg(theme.menu_selected_fg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                filter_spans.push(Span::styled(
                    pill.label(),
                    Style::default().fg(theme.comment),
                ));
            }
        }
        filter_spans.push(Span::styled(
            format!(
                "  ({}/{})",
                self.references.len(),
                self.all_references.len()
            ),
            Style::default().fg(theme.dialog_fg),
        ));
        f.render_widget(Paragraph::new(Line::from(filter_spans)), layout[0]);

        self.list_area.set(layout[1]);
        let items: Vec<ListItem> = self
            .list_items
            .iter()
            .map(|t| ListItem::new(t.clone()))
            .collect();

        let list = List::new(items)
            .highlight_style(
                Style::default()
                    .bg(theme.menu_selected_bg)
                    .fg(theme.menu_selected_fg)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol(">> ");

        let mut state = self.list_state.borrow_mut();
        state.select(Some(self.selected_index));
        f.render_stateful_widget(list, layout[1], &mut state);

        let footer =
            Paragraph::new(" ↑↓/jk: select │ Tab/a/r/w/c/J/o: filter │ Enter: jump │ Esc: close")
                .style(Style::default().fg(theme.comment));
        f.render_widget(footer, layout[2]);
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
            KeyCode::Home => {
                self.selected_index = 0;
                WidgetResult::Handled
            }
            KeyCode::End => {
                if !self.references.is_empty() {
                    self.selected_index = self.references.len() - 1;
                }
                WidgetResult::Handled
            }
            KeyCode::PageDown => {
                if !self.references.is_empty() {
                    self.selected_index = (self.selected_index + 10).min(self.references.len() - 1);
                }
                WidgetResult::Handled
            }
            KeyCode::PageUp => {
                self.selected_index = self.selected_index.saturating_sub(10);
                WidgetResult::Handled
            }
            KeyCode::Tab => {
                self.filter = self.filter.next();
                self.apply_filter();
                WidgetResult::Handled
            }
            KeyCode::BackTab => {
                self.filter = self.filter.prev();
                self.apply_filter();
                WidgetResult::Handled
            }
            KeyCode::Char('a') if key.modifiers.is_empty() => {
                self.filter = XRefFilter::All;
                self.apply_filter();
                WidgetResult::Handled
            }
            KeyCode::Char('r') if key.modifiers.is_empty() => {
                self.filter = XRefFilter::Read;
                self.apply_filter();
                WidgetResult::Handled
            }
            KeyCode::Char('w') if key.modifiers.is_empty() => {
                self.filter = XRefFilter::Write;
                self.apply_filter();
                WidgetResult::Handled
            }
            KeyCode::Char('c') if key.modifiers.is_empty() => {
                self.filter = XRefFilter::Call;
                self.apply_filter();
                WidgetResult::Handled
            }
            KeyCode::Char('J')
                if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
            {
                self.filter = XRefFilter::Jump;
                self.apply_filter();
                WidgetResult::Handled
            }
            KeyCode::Char('o') if key.modifiers.is_empty() => {
                self.filter = XRefFilter::Offset;
                self.apply_filter();
                WidgetResult::Handled
            }
            KeyCode::Enter => {
                if let Some(xref) = self.references.get(self.selected_index) {
                    WidgetResult::Action(Self::action_for_xref(xref))
                } else {
                    WidgetResult::Close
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
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.previous();
                WidgetResult::Handled
            }
            MouseEventKind::ScrollDown => {
                self.next();
                WidgetResult::Handled
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if !widget::rect_contains(dialog_area, mouse.column, mouse.row) {
                    ui_state.set_status_message("Ready");
                    return WidgetResult::Close;
                }
                let list_area = self.list_area.get();
                if widget::rect_contains(list_area, mouse.column, mouse.row) {
                    let rel_row = usize::from(mouse.row.saturating_sub(list_area.y));
                    let clicked_idx = self.list_state.borrow().offset().saturating_add(rel_row);
                    if let Some(xref) = self.references.get(clicked_idx) {
                        self.selected_index = clicked_idx;
                        return WidgetResult::Action(Self::action_for_xref(xref));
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

    #[test]
    fn test_find_references_dialog_filter_keys_footer_and_mouse() {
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

        let mut dialog = FindReferencesDialog::new(
            &app_state,
            target,
            FindReferencesTarget::Location(Location::external_base(target)),
        );
        let mut ui_state = UIState::new(Theme::default());

        assert_eq!(dialog.filter, XRefFilter::All);
        assert_eq!(dialog.references.len(), 6);

        // 'w' filters to Write + ReadModifyWrite (2 entries)
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.filter, XRefFilter::Write);
        assert_eq!(dialog.references.len(), 2);

        // 'r' filters to Read + ReadModifyWrite (2 entries)
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.filter, XRefFilter::Read);
        assert_eq!(dialog.references.len(), 2);

        // 'J' filters to Jump (1 entry)
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.filter, XRefFilter::Jump);
        assert_eq!(dialog.references.len(), 1);
        assert_eq!(dialog.references[0].from, Addr(0x100C));

        // Tab cycles Jump -> Offset
        dialog.handle_input(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.filter, XRefFilter::Offset);
        assert_eq!(dialog.references[0].from, Addr(0x100F));

        // 'a' resets back to All
        dialog.handle_input(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(dialog.filter, XRefFilter::All);
        assert_eq!(dialog.references.len(), 6);

        // Render and verify filter pills + footer, then click first row
        let mut terminal = Terminal::new(TestBackend::new(90, 20)).expect("terminal");
        terminal
            .draw(|f| dialog.render(f, f.area(), &app_state, &mut ui_state))
            .expect("draw FindReferencesDialog");

        let buffer = terminal.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                rendered.push_str(buffer[(x, y)].symbol());
            }
            rendered.push('\n');
        }
        assert!(rendered.contains("[All]"), "{rendered}");
        assert!(rendered.contains("(6/6)"), "{rendered}");
        assert!(rendered.contains("Tab/a/r/w/c/J/o: filter"), "{rendered}");

        let list_area = dialog.list_area.get();
        let res = dialog.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: list_area.x + 1,
                row: list_area.y,
                modifiers: KeyModifiers::NONE,
            },
            &mut app_state,
            &mut ui_state,
        );
        assert_eq!(
            res,
            WidgetResult::Action(AppAction::NavigateToAddress(Addr(0x1000)))
        );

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
