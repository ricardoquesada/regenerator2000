//! Rendering functions for the top application menu bar and popup dropdowns.

use super::menu_model::{MenuCategory, MenuState};
use crate::theme::Theme;
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

/// Live VICE debugger execution state displayed on the top menu bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViceStatusBadge {
    /// Target machine is currently executing.
    Running,
    /// Target machine is paused in the debugger.
    Paused,
}

/// Optional live status badges rendered right-aligned on the top menu bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MenuStatusBadges<'status> {
    /// Available upstream release version string, if a newer release was detected.
    pub new_version: Option<&'status str>,
    /// Active HTTP MCP server port when the MCP server is running.
    pub mcp_port: Option<u16>,
    /// Live VICE monitor execution status when connected.
    pub vice_status: Option<ViceStatusBadge>,
}

/// Renders the top application menu bar and right-aligned live status badges.
pub fn render_menu(
    f: &mut Frame,
    area: Rect,
    menu_state: &MenuState,
    theme: &Theme,
    badges: &MenuStatusBadges<'_>,
) {
    let mut spans = Vec::new();

    for (i, category) in menu_state.categories.iter().enumerate() {
        let style = if menu_state.active && i == menu_state.selected_category {
            Style::default()
                .bg(theme.menu_selected_bg)
                .fg(theme.menu_selected_fg)
        } else {
            Style::default().bg(theme.menu_bg).fg(theme.menu_fg)
        };

        if let Some(byte_idx) = category.name.char_indices().find_map(|(idx, ch)| {
            ch.eq_ignore_ascii_case(&category.accelerator)
                .then_some(idx)
        }) {
            let accel_len = category.name[byte_idx..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            let before = &category.name[..byte_idx];
            let accel = &category.name[byte_idx..byte_idx + accel_len];
            let after = &category.name[byte_idx + accel_len..];

            spans.push(Span::styled(" ", style));
            if !before.is_empty() {
                spans.push(Span::styled(before.to_string(), style));
            }
            spans.push(Span::styled(
                accel.to_string(),
                style.add_modifier(Modifier::UNDERLINED),
            ));
            spans.push(Span::styled(format!("{after} "), style));
        } else {
            spans.push(Span::styled(format!(" {} ", category.name), style));
        }
    }

    // Fill the rest of the line
    let menu_bar = Paragraph::new(Line::from(spans))
        .style(Style::default().bg(theme.menu_bg).fg(theme.menu_fg));
    f.render_widget(menu_bar, area);

    // Render status badges right-to-left on the right side of the menu bar without overlapping categories.
    let categories_width: u16 = menu_state
        .categories
        .iter()
        .map(MenuCategory::bar_width)
        .sum();
    let min_x = area.x.saturating_add(categories_width).saturating_add(1);
    let mut right_edge = area.x.saturating_add(area.width);

    let mut badge_specs: Vec<(String, Style)> = Vec::new();
    if let Some(version) = badges.new_version {
        badge_specs.push((
            format!(" New version {version} available "),
            Style::default()
                .bg(theme.highlight_fg)
                .fg(theme.menu_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(port) = badges.mcp_port {
        badge_specs.push((
            format!(" MCP :{port} "),
            Style::default()
                .bg(theme.menu_selected_bg)
                .fg(theme.menu_selected_fg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(status) = badges.vice_status {
        let label = match status {
            ViceStatusBadge::Running => " VICE: RUN ",
            ViceStatusBadge::Paused => " VICE: PAUSED ",
        };
        badge_specs.push((
            label.to_string(),
            Style::default()
                .bg(theme.highlight_fg)
                .fg(theme.menu_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    for (text, style) in badge_specs {
        let badge_width = u16::try_from(text.chars().count()).unwrap_or(u16::MAX);
        if badge_width == 0 {
            continue;
        }
        let Some(start_x) = right_edge.checked_sub(badge_width) else {
            break;
        };
        if start_x < min_x {
            break;
        }
        let badge_area = Rect::new(start_x, area.y, badge_width, 1);
        f.render_widget(Paragraph::new(text).style(style), badge_area);
        right_edge = start_x.saturating_sub(1);
    }
}

/// Renders the active dropdown popup menu for the currently selected [`MenuState`] category.
pub fn render_menu_popup(f: &mut Frame, top_area: Rect, menu_state: &MenuState, theme: &Theme) {
    let category = &menu_state.categories[menu_state.selected_category];
    let widths = category.column_widths();
    let max_name_len = widths.name;
    let max_shortcut_len = widths.shortcut;
    let bar_area = Rect::new(top_area.x, top_area.y, top_area.width, 1);
    let area = menu_state.popup_rect(bar_area, f.area());

    f.render_widget(Clear, area);

    let items: Vec<ListItem> = category
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            if item.is_separator {
                let separator_len = (area.width as usize).saturating_sub(2);
                let separator = "─".repeat(separator_len);
                return ListItem::new(separator).style(Style::default().fg(theme.menu_fg));
            }

            let mut style = if Some(i) == menu_state.selected_item {
                Style::default()
                    .bg(theme.menu_selected_bg)
                    .fg(theme.menu_selected_fg)
            } else {
                Style::default().bg(theme.menu_bg).fg(theme.menu_fg)
            };

            if item.disabled {
                style = style.fg(theme.menu_disabled_fg).add_modifier(Modifier::DIM);
                if Some(i) == menu_state.selected_item {
                    style = Style::default()
                        .bg(theme.menu_selected_bg)
                        .fg(theme.menu_disabled_fg)
                        .add_modifier(Modifier::DIM);
                }
            }

            let shortcut = item.shortcut.clone().unwrap_or_default();
            let name = &item.name;
            let content = format!("{name:<max_name_len$}  {shortcut:>max_shortcut_len$}");
            ListItem::new(content).style(style)
        })
        .collect();

    let inner_height = (area.height as usize).saturating_sub(2);
    let offset = menu_state.popup_scroll_offset(inner_height);
    let has_more_above = offset > 0;
    let has_more_below = offset.saturating_add(inner_height) < category.items.len();

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.dialog_border))
        .style(Style::default().bg(theme.menu_bg).fg(theme.menu_fg));
    if has_more_above {
        block = block.title_top(Line::from(" ▲ ").alignment(Alignment::Center));
    }
    if has_more_below {
        block = block.title_bottom(Line::from(" ▼ ").alignment(Alignment::Center));
    }

    let list = List::new(items).block(block);

    let mut state = ListState::default()
        .with_offset(offset)
        .with_selected(menu_state.selected_item);
    f.render_stateful_widget(list, area, &mut state);
}
