//! TOML-based theme file loading, saving, and serialization.
//!
//! [`ThemeFile`] serializes and deserializes [`Theme`] values in `theme-*.toml`
//! files so users can create custom themes.
//!
//! [`mod@include_dir`] embeds the built-in `theme-*.toml` files from
//! `assets/themes/` and loads them at runtime. User-created themes in the
//! configuration directory override built-in themes with the same name.
//!
//! # File format
//!
//! Theme files are TOML documents whose keys match the fields of [`Theme`].
//! Each color uses a 6-digit hex string (`"#RRGGBB"`). An optional `base` key
//! names a built-in theme that supplies default values for omitted fields.
//!
//! ```text
//! name = "Green Screen"
//! base = "Solarized Dark"
//! background = "#001100"
//! foreground = "#33FF33"
//! ```

use crate::theme::Theme;
use anyhow::{Context, Result};
use directories::ProjectDirs;
use include_dir::{Dir, include_dir};
use ratatui::style::Color;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Embedded built-in theme TOML files.
static THEMES_DIR: Dir = include_dir!("$CARGO_MANIFEST_DIR/assets/themes");

/// Global cache of built-in themes loaded from the embedded assets.
static BUILTIN_THEMES: OnceLock<Vec<Theme>> = OnceLock::new();

/// Global cache of custom themes loaded from the user's config directory.
static CUSTOM_THEMES: OnceLock<Vec<Theme>> = OnceLock::new();

// ---------------------------------------------------------------------------
// Hex color helpers
// ---------------------------------------------------------------------------

/// Parse a hex color string (`#RRGGBB` or `RRGGBB`) into a ratatui [`Color`].
///
/// Returns `None` if the string is not a valid 6-digit hex color.
#[must_use]
pub fn parse_hex_color(s: &str) -> Option<Color> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

/// Convert a ratatui [`Color`] to a hex string (`#RRGGBB`).
///
/// Named colors that don't have an explicit RGB value are returned as
/// `#000000` (black) for `Color::Black`, `#FFFFFF` for `Color::White`,
/// and `#000000` as a fallback for other indexed colors.
#[must_use]
pub fn color_to_hex(c: Color) -> String {
    match c {
        Color::Rgb(r, g, b) => format!("#{r:02X}{g:02X}{b:02X}"),
        Color::Black => "#000000".to_string(),
        Color::White => "#FFFFFF".to_string(),
        _ => "#000000".to_string(),
    }
}

// ---------------------------------------------------------------------------
// ThemeFile — TOML-serializable theme representation
// ---------------------------------------------------------------------------

/// A TOML-serializable representation of a [`Theme`].
///
/// Every color field is `Option<String>` so that partial theme files can
/// inherit unset values from a base theme.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThemeFile {
    /// Display name of the theme.
    pub name: String,

    /// Optional base theme name.  Unset fields inherit from this built-in.
    /// Defaults to `"Solarized Dark"` when absent.
    #[serde(default)]
    pub base: Option<String>,

    // -- Base colors --
    /// Hex override for [`Theme::background`].
    pub background: Option<String>,
    /// Hex override for [`Theme::foreground`].
    pub foreground: Option<String>,
    /// Hex override for [`Theme::border_active`].
    pub border_active: Option<String>,
    /// Hex override for [`Theme::border_inactive`].
    pub border_inactive: Option<String>,
    /// Hex override for [`Theme::selection_bg`].
    pub selection_bg: Option<String>,
    /// Hex override for [`Theme::selection_fg`].
    pub selection_fg: Option<String>,
    /// Hex override for [`Theme::block_selection_bg`].
    pub block_selection_bg: Option<String>,
    /// Hex override for [`Theme::block_selection_fg`].
    pub block_selection_fg: Option<String>,
    /// Hex override for [`Theme::status_bar_bg`].
    pub status_bar_bg: Option<String>,
    /// Hex override for [`Theme::status_bar_fg`].
    pub status_bar_fg: Option<String>,

    // -- Code / Disassembly --
    /// Hex override for [`Theme::address`].
    pub address: Option<String>,
    /// Hex override for [`Theme::bytes`].
    pub bytes: Option<String>,
    /// Hex override for [`Theme::mnemonic`].
    pub mnemonic: Option<String>,
    /// Hex override for [`Theme::operand`].
    pub operand: Option<String>,
    /// Hex override for [`Theme::label`].
    pub label: Option<String>,
    /// Hex override for [`Theme::label_def`].
    pub label_def: Option<String>,
    /// Hex override for [`Theme::comment`].
    pub comment: Option<String>,
    /// Hex override for [`Theme::arrow`].
    pub arrow: Option<String>,
    /// Hex override for [`Theme::collapsed_block`].
    pub collapsed_block: Option<String>,
    /// Hex override for [`Theme::collapsed_block_bg`].
    pub collapsed_block_bg: Option<String>,

    // -- Hex View --
    /// Hex override for [`Theme::hex_bytes`].
    pub hex_bytes: Option<String>,
    /// Hex override for [`Theme::hex_ascii`].
    pub hex_ascii: Option<String>,
    /// Optional 18-element hex override list for [`Theme::hex_color_palette`].
    pub hex_color_palette: Option<Vec<String>>,

    // -- UI Elements --
    /// Hex override for [`Theme::dialog_bg`].
    pub dialog_bg: Option<String>,
    /// Hex override for [`Theme::dialog_fg`].
    pub dialog_fg: Option<String>,
    /// Hex override for [`Theme::dialog_border`].
    pub dialog_border: Option<String>,
    /// Hex override for [`Theme::menu_bg`].
    pub menu_bg: Option<String>,
    /// Hex override for [`Theme::menu_fg`].
    pub menu_fg: Option<String>,
    /// Hex override for [`Theme::menu_selected_bg`].
    pub menu_selected_bg: Option<String>,
    /// Hex override for [`Theme::menu_selected_fg`].
    pub menu_selected_fg: Option<String>,
    /// Hex override for [`Theme::menu_disabled_fg`].
    pub menu_disabled_fg: Option<String>,

    /// Hex override for [`Theme::sprite_multicolor_1`].
    pub sprite_multicolor_1: Option<String>,
    /// Hex override for [`Theme::sprite_multicolor_2`].
    pub sprite_multicolor_2: Option<String>,
    /// Hex override for [`Theme::charset_multicolor_1`].
    pub charset_multicolor_1: Option<String>,
    /// Hex override for [`Theme::charset_multicolor_2`].
    pub charset_multicolor_2: Option<String>,

    // -- Highlights --
    /// Hex override for [`Theme::highlight_fg`].
    pub highlight_fg: Option<String>,
    /// Hex override for [`Theme::highlight_bg`].
    pub highlight_bg: Option<String>,
    /// Hex override for [`Theme::error_fg`].
    pub error_fg: Option<String>,

    // -- Block Types (Foregrounds) --
    /// Hex override for [`Theme::block_code_fg`].
    pub block_code_fg: Option<String>,
    /// Hex override for [`Theme::block_scope_fg`].
    pub block_scope_fg: Option<String>,
    /// Hex override for [`Theme::block_data_byte_fg`].
    pub block_data_byte_fg: Option<String>,
    /// Hex override for [`Theme::block_data_word_fg`].
    pub block_data_word_fg: Option<String>,
    /// Hex override for [`Theme::block_address_fg`].
    pub block_address_fg: Option<String>,
    /// Hex override for [`Theme::block_petscii_text_fg`].
    pub block_petscii_text_fg: Option<String>,
    /// Hex override for [`Theme::block_screencode_text_fg`].
    pub block_screencode_text_fg: Option<String>,
    /// Hex override for [`Theme::block_lohi_fg`].
    pub block_lohi_fg: Option<String>,
    /// Hex override for [`Theme::block_hilo_fg`].
    pub block_hilo_fg: Option<String>,
    /// Hex override for [`Theme::block_external_file_fg`].
    pub block_external_file_fg: Option<String>,
    /// Hex override for [`Theme::block_undefined_fg`].
    pub block_undefined_fg: Option<String>,
    /// Hex override for [`Theme::block_splitter_fg`].
    pub block_splitter_fg: Option<String>,

    // -- Block Types (Backgrounds) --
    /// Hex override for [`Theme::block_code_bg`].
    pub block_code_bg: Option<String>,
    /// Hex override for [`Theme::block_scope_bg`].
    pub block_scope_bg: Option<String>,
    /// Hex override for [`Theme::block_data_byte_bg`].
    pub block_data_byte_bg: Option<String>,
    /// Hex override for [`Theme::block_data_word_bg`].
    pub block_data_word_bg: Option<String>,
    /// Hex override for [`Theme::block_address_bg`].
    pub block_address_bg: Option<String>,
    /// Hex override for [`Theme::block_petscii_text_bg`].
    pub block_petscii_text_bg: Option<String>,
    /// Hex override for [`Theme::block_screencode_text_bg`].
    pub block_screencode_text_bg: Option<String>,
    /// Hex override for [`Theme::block_lohi_bg`].
    pub block_lohi_bg: Option<String>,
    /// Hex override for [`Theme::block_hilo_bg`].
    pub block_hilo_bg: Option<String>,
    /// Hex override for [`Theme::block_external_file_bg`].
    pub block_external_file_bg: Option<String>,
    /// Hex override for [`Theme::block_undefined_bg`].
    pub block_undefined_bg: Option<String>,
    /// Hex override for [`Theme::block_splitter_bg`].
    pub block_splitter_bg: Option<String>,
    /// Hex override for [`Theme::minimap_cursor_fg`].
    pub minimap_cursor_fg: Option<String>,
}

/// Resolve an optional hex string against a fallback color.
fn resolve_color(opt: Option<&str>, fallback: Color) -> Color {
    opt.and_then(parse_hex_color).unwrap_or(fallback)
}

impl ThemeFile {
    /// Convert a [`Theme`] into a fully-populated [`ThemeFile`].
    #[must_use]
    pub fn from_theme(theme: &Theme) -> Self {
        Self {
            name: theme.name.clone(),
            base: None,
            background: Some(color_to_hex(theme.background)),
            foreground: Some(color_to_hex(theme.foreground)),
            border_active: Some(color_to_hex(theme.border_active)),
            border_inactive: Some(color_to_hex(theme.border_inactive)),
            selection_bg: Some(color_to_hex(theme.selection_bg)),
            selection_fg: Some(color_to_hex(theme.selection_fg)),
            block_selection_bg: Some(color_to_hex(theme.block_selection_bg)),
            block_selection_fg: Some(color_to_hex(theme.block_selection_fg)),
            status_bar_bg: Some(color_to_hex(theme.status_bar_bg)),
            status_bar_fg: Some(color_to_hex(theme.status_bar_fg)),
            address: Some(color_to_hex(theme.address)),
            bytes: Some(color_to_hex(theme.bytes)),
            mnemonic: Some(color_to_hex(theme.mnemonic)),
            operand: Some(color_to_hex(theme.operand)),
            label: Some(color_to_hex(theme.label)),
            label_def: Some(color_to_hex(theme.label_def)),
            comment: Some(color_to_hex(theme.comment)),
            arrow: Some(color_to_hex(theme.arrow)),
            collapsed_block: Some(color_to_hex(theme.collapsed_block)),
            collapsed_block_bg: Some(color_to_hex(theme.collapsed_block_bg)),
            hex_bytes: Some(color_to_hex(theme.hex_bytes)),
            hex_ascii: Some(color_to_hex(theme.hex_ascii)),
            hex_color_palette: Some(
                theme
                    .hex_color_palette
                    .iter()
                    .map(|c| color_to_hex(*c))
                    .collect(),
            ),
            dialog_bg: Some(color_to_hex(theme.dialog_bg)),
            dialog_fg: Some(color_to_hex(theme.dialog_fg)),
            dialog_border: Some(color_to_hex(theme.dialog_border)),
            menu_bg: Some(color_to_hex(theme.menu_bg)),
            menu_fg: Some(color_to_hex(theme.menu_fg)),
            menu_selected_bg: Some(color_to_hex(theme.menu_selected_bg)),
            menu_selected_fg: Some(color_to_hex(theme.menu_selected_fg)),
            menu_disabled_fg: Some(color_to_hex(theme.menu_disabled_fg)),
            sprite_multicolor_1: Some(color_to_hex(theme.sprite_multicolor_1)),
            sprite_multicolor_2: Some(color_to_hex(theme.sprite_multicolor_2)),
            charset_multicolor_1: Some(color_to_hex(theme.charset_multicolor_1)),
            charset_multicolor_2: Some(color_to_hex(theme.charset_multicolor_2)),
            highlight_fg: Some(color_to_hex(theme.highlight_fg)),
            highlight_bg: Some(color_to_hex(theme.highlight_bg)),
            error_fg: Some(color_to_hex(theme.error_fg)),
            block_code_fg: Some(color_to_hex(theme.block_code_fg)),
            block_scope_fg: Some(color_to_hex(theme.block_scope_fg)),
            block_data_byte_fg: Some(color_to_hex(theme.block_data_byte_fg)),
            block_data_word_fg: Some(color_to_hex(theme.block_data_word_fg)),
            block_address_fg: Some(color_to_hex(theme.block_address_fg)),
            block_petscii_text_fg: Some(color_to_hex(theme.block_petscii_text_fg)),
            block_screencode_text_fg: Some(color_to_hex(theme.block_screencode_text_fg)),
            block_lohi_fg: Some(color_to_hex(theme.block_lohi_fg)),
            block_hilo_fg: Some(color_to_hex(theme.block_hilo_fg)),
            block_external_file_fg: Some(color_to_hex(theme.block_external_file_fg)),
            block_undefined_fg: Some(color_to_hex(theme.block_undefined_fg)),
            block_splitter_fg: Some(color_to_hex(theme.block_splitter_fg)),
            block_code_bg: Some(color_to_hex(theme.block_code_bg)),
            block_scope_bg: Some(color_to_hex(theme.block_scope_bg)),
            block_data_byte_bg: Some(color_to_hex(theme.block_data_byte_bg)),
            block_data_word_bg: Some(color_to_hex(theme.block_data_word_bg)),
            block_address_bg: Some(color_to_hex(theme.block_address_bg)),
            block_petscii_text_bg: Some(color_to_hex(theme.block_petscii_text_bg)),
            block_screencode_text_bg: Some(color_to_hex(theme.block_screencode_text_bg)),
            block_lohi_bg: Some(color_to_hex(theme.block_lohi_bg)),
            block_hilo_bg: Some(color_to_hex(theme.block_hilo_bg)),
            block_external_file_bg: Some(color_to_hex(theme.block_external_file_bg)),
            block_undefined_bg: Some(color_to_hex(theme.block_undefined_bg)),
            block_splitter_bg: Some(color_to_hex(theme.block_splitter_bg)),
            minimap_cursor_fg: Some(color_to_hex(theme.minimap_cursor_fg)),
        }
    }

    /// Convert this file representation into a runtime [`Theme`].
    ///
    /// Fields that are `None` fall back to the base theme identified by
    /// [`Self::base`].  If `base` is not set, `"Solarized Dark"` is used.
    #[must_use]
    pub fn to_theme(&self) -> Theme {
        let fallback = builtin_theme_by_name(self.base.as_deref().unwrap_or("Solarized Dark"));

        // Resolve the hex palette, falling back entry-by-entry.
        let hex_palette = if let Some(ref palette) = self.hex_color_palette {
            let mut result = fallback.hex_color_palette;
            for (i, hex) in palette.iter().enumerate().take(18) {
                if let Some(c) = parse_hex_color(hex) {
                    result[i] = c;
                }
            }
            result
        } else {
            fallback.hex_color_palette
        };

        Theme {
            name: self.name.clone(),
            background: resolve_color(self.background.as_deref(), fallback.background),
            foreground: resolve_color(self.foreground.as_deref(), fallback.foreground),
            border_active: resolve_color(self.border_active.as_deref(), fallback.border_active),
            border_inactive: resolve_color(
                self.border_inactive.as_deref(),
                fallback.border_inactive,
            ),
            selection_bg: resolve_color(self.selection_bg.as_deref(), fallback.selection_bg),
            selection_fg: resolve_color(self.selection_fg.as_deref(), fallback.selection_fg),
            block_selection_bg: resolve_color(
                self.block_selection_bg.as_deref(),
                fallback.block_selection_bg,
            ),
            block_selection_fg: resolve_color(
                self.block_selection_fg.as_deref(),
                fallback.block_selection_fg,
            ),
            status_bar_bg: resolve_color(self.status_bar_bg.as_deref(), fallback.status_bar_bg),
            status_bar_fg: resolve_color(self.status_bar_fg.as_deref(), fallback.status_bar_fg),
            address: resolve_color(self.address.as_deref(), fallback.address),
            bytes: resolve_color(self.bytes.as_deref(), fallback.bytes),
            mnemonic: resolve_color(self.mnemonic.as_deref(), fallback.mnemonic),
            operand: resolve_color(self.operand.as_deref(), fallback.operand),
            label: resolve_color(self.label.as_deref(), fallback.label),
            label_def: resolve_color(self.label_def.as_deref(), fallback.label_def),
            comment: resolve_color(self.comment.as_deref(), fallback.comment),
            arrow: resolve_color(self.arrow.as_deref(), fallback.arrow),
            collapsed_block: resolve_color(
                self.collapsed_block.as_deref(),
                fallback.collapsed_block,
            ),
            collapsed_block_bg: resolve_color(
                self.collapsed_block_bg.as_deref(),
                fallback.collapsed_block_bg,
            ),
            hex_bytes: resolve_color(self.hex_bytes.as_deref(), fallback.hex_bytes),
            hex_ascii: resolve_color(self.hex_ascii.as_deref(), fallback.hex_ascii),
            hex_color_palette: hex_palette,
            dialog_bg: resolve_color(self.dialog_bg.as_deref(), fallback.dialog_bg),
            dialog_fg: resolve_color(self.dialog_fg.as_deref(), fallback.dialog_fg),
            dialog_border: resolve_color(self.dialog_border.as_deref(), fallback.dialog_border),
            menu_bg: resolve_color(self.menu_bg.as_deref(), fallback.menu_bg),
            menu_fg: resolve_color(self.menu_fg.as_deref(), fallback.menu_fg),
            menu_selected_bg: resolve_color(
                self.menu_selected_bg.as_deref(),
                fallback.menu_selected_bg,
            ),
            menu_selected_fg: resolve_color(
                self.menu_selected_fg.as_deref(),
                fallback.menu_selected_fg,
            ),
            menu_disabled_fg: resolve_color(
                self.menu_disabled_fg.as_deref(),
                fallback.menu_disabled_fg,
            ),
            sprite_multicolor_1: resolve_color(
                self.sprite_multicolor_1.as_deref(),
                fallback.sprite_multicolor_1,
            ),
            sprite_multicolor_2: resolve_color(
                self.sprite_multicolor_2.as_deref(),
                fallback.sprite_multicolor_2,
            ),
            charset_multicolor_1: resolve_color(
                self.charset_multicolor_1.as_deref(),
                fallback.charset_multicolor_1,
            ),
            charset_multicolor_2: resolve_color(
                self.charset_multicolor_2.as_deref(),
                fallback.charset_multicolor_2,
            ),
            highlight_fg: resolve_color(self.highlight_fg.as_deref(), fallback.highlight_fg),
            highlight_bg: resolve_color(self.highlight_bg.as_deref(), fallback.highlight_bg),
            error_fg: resolve_color(self.error_fg.as_deref(), fallback.error_fg),
            block_code_fg: resolve_color(self.block_code_fg.as_deref(), fallback.block_code_fg),
            block_scope_fg: resolve_color(self.block_scope_fg.as_deref(), fallback.block_scope_fg),
            block_data_byte_fg: resolve_color(
                self.block_data_byte_fg.as_deref(),
                fallback.block_data_byte_fg,
            ),
            block_data_word_fg: resolve_color(
                self.block_data_word_fg.as_deref(),
                fallback.block_data_word_fg,
            ),
            block_address_fg: resolve_color(
                self.block_address_fg.as_deref(),
                fallback.block_address_fg,
            ),
            block_petscii_text_fg: resolve_color(
                self.block_petscii_text_fg.as_deref(),
                fallback.block_petscii_text_fg,
            ),
            block_screencode_text_fg: resolve_color(
                self.block_screencode_text_fg.as_deref(),
                fallback.block_screencode_text_fg,
            ),
            block_lohi_fg: resolve_color(self.block_lohi_fg.as_deref(), fallback.block_lohi_fg),
            block_hilo_fg: resolve_color(self.block_hilo_fg.as_deref(), fallback.block_hilo_fg),
            block_external_file_fg: resolve_color(
                self.block_external_file_fg.as_deref(),
                fallback.block_external_file_fg,
            ),
            block_undefined_fg: resolve_color(
                self.block_undefined_fg.as_deref(),
                fallback.block_undefined_fg,
            ),
            block_splitter_fg: resolve_color(
                self.block_splitter_fg.as_deref(),
                fallback.block_splitter_fg,
            ),
            block_code_bg: resolve_color(self.block_code_bg.as_deref(), fallback.block_code_bg),
            block_scope_bg: resolve_color(self.block_scope_bg.as_deref(), fallback.block_scope_bg),
            block_data_byte_bg: resolve_color(
                self.block_data_byte_bg.as_deref(),
                fallback.block_data_byte_bg,
            ),
            block_data_word_bg: resolve_color(
                self.block_data_word_bg.as_deref(),
                fallback.block_data_word_bg,
            ),
            block_address_bg: resolve_color(
                self.block_address_bg.as_deref(),
                fallback.block_address_bg,
            ),
            block_petscii_text_bg: resolve_color(
                self.block_petscii_text_bg.as_deref(),
                fallback.block_petscii_text_bg,
            ),
            block_screencode_text_bg: resolve_color(
                self.block_screencode_text_bg.as_deref(),
                fallback.block_screencode_text_bg,
            ),
            block_lohi_bg: resolve_color(self.block_lohi_bg.as_deref(), fallback.block_lohi_bg),
            block_hilo_bg: resolve_color(self.block_hilo_bg.as_deref(), fallback.block_hilo_bg),
            block_external_file_bg: resolve_color(
                self.block_external_file_bg.as_deref(),
                fallback.block_external_file_bg,
            ),
            block_undefined_bg: resolve_color(
                self.block_undefined_bg.as_deref(),
                fallback.block_undefined_bg,
            ),
            block_splitter_bg: resolve_color(
                self.block_splitter_bg.as_deref(),
                fallback.block_splitter_bg,
            ),
            minimap_cursor_fg: resolve_color(
                self.minimap_cursor_fg.as_deref(),
                fallback.minimap_cursor_fg,
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// Built-in theme loading from embedded assets
// ---------------------------------------------------------------------------

/// Load all built-in themes from the embedded `assets/themes/` directory.
fn load_builtin_themes() -> Vec<Theme> {
    let mut themes = Vec::new();
    for file in THEMES_DIR.files() {
        let Some(filename) = file.path().file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !filename.starts_with("theme-")
            || !file
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        {
            continue;
        }
        let Some(content) = file.contents_utf8() else {
            continue;
        };
        match toml::from_str::<ThemeFile>(content) {
            Ok(tf) => themes.push(tf.to_theme()),
            Err(e) => {
                log::warn!("Failed to parse built-in theme {filename}: {e}");
            }
        }
    }
    themes
}

/// Access the lazily-initialized built-in theme cache.
fn builtin_themes() -> &'static [Theme] {
    BUILTIN_THEMES.get_or_init(load_builtin_themes).as_slice()
}

/// Find a built-in theme by display name.
///
/// Returns `None` if no built-in theme with the given name exists.
#[must_use]
pub fn find_builtin_theme(name: &str) -> Option<Theme> {
    builtin_themes().iter().find(|t| t.name == name).cloned()
}

/// Return the display names of all built-in themes in a deterministic,
/// user-friendly order.
#[must_use]
pub fn builtin_theme_names() -> Vec<String> {
    // Return names in a deterministic, user-friendly order.
    let order = [
        "Solarized Dark",
        "Solarized Light",
        "Dracula",
        "Gruvbox Dark",
        "Gruvbox Light",
        "Monokai",
        "Nord",
        "Catppuccin Mocha",
        "Catppuccin Latte",
    ];
    let builtins = builtin_themes();
    let mut names = Vec::new();
    // First add names in preferred order
    for preferred in &order {
        if builtins.iter().any(|t| t.name == *preferred) {
            names.push((*preferred).to_string());
        }
    }
    // Then add any remaining built-in themes not in the preferred order
    for theme in builtins {
        if !names.iter().any(|n| n == &theme.name) {
            names.push(theme.name.clone());
        }
    }
    names
}

/// Looks up a built-in theme by name and falls back to `"Solarized Dark"`.
///
/// Reads [`BUILTIN_THEMES`] via [`OnceLock::get`] rather than [`OnceLock::get_or_init`] so
/// calling this function while `load_builtin_themes` is initializing [`BUILTIN_THEMES`] never
/// deadlocks on re-entrant `OnceLock` initialization.
#[must_use]
pub(crate) fn builtin_theme_by_name(name: &str) -> Theme {
    if let Some(themes) = BUILTIN_THEMES.get() {
        return themes
            .iter()
            .find(|t| t.name == name)
            .cloned()
            .unwrap_or_else(default_fallback_theme);
    }
    if name != "Solarized Dark" {
        for file in THEMES_DIR.files() {
            let Some(filename) = file.path().file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !filename.starts_with("theme-")
                || !file
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
            {
                continue;
            }
            let Some(content) = file.contents_utf8() else {
                continue;
            };
            if let Ok(mut tf) = toml::from_str::<ThemeFile>(content)
                && tf.name == name
            {
                tf.base = None;
                return tf.to_theme();
            }
        }
    }
    default_fallback_theme()
}

/// Hardcoded fallback theme matching `assets/themes/theme-solarized_dark.toml`.
#[must_use]
pub fn default_fallback_theme() -> Theme {
    Theme {
        name: "Solarized Dark".to_string(),
        background: Color::Rgb(0, 43, 54),
        foreground: Color::Rgb(131, 148, 150),
        border_active: Color::Rgb(38, 139, 210),
        border_inactive: Color::Rgb(88, 110, 117),
        selection_bg: Color::Rgb(7, 54, 66),
        selection_fg: Color::Rgb(147, 161, 161),
        block_selection_bg: Color::Rgb(7, 54, 66),
        block_selection_fg: Color::Rgb(147, 161, 161),
        status_bar_bg: Color::Rgb(7, 54, 66),
        status_bar_fg: Color::Rgb(147, 161, 161),
        address: Color::Rgb(181, 137, 0),
        bytes: Color::Rgb(88, 110, 117),
        mnemonic: Color::Rgb(38, 139, 210),
        operand: Color::Rgb(147, 161, 161),
        label: Color::Rgb(211, 54, 130),
        label_def: Color::Rgb(211, 54, 130),
        comment: Color::Rgb(88, 110, 117),
        arrow: Color::Rgb(88, 110, 117),
        collapsed_block: Color::Rgb(181, 137, 0),
        collapsed_block_bg: Color::Rgb(0, 43, 54),
        hex_bytes: Color::Rgb(147, 161, 161),
        hex_ascii: Color::Rgb(42, 161, 152),
        hex_color_palette: [
            Color::Rgb(128, 128, 128),
            Color::Rgb(230, 83, 136),
            Color::Rgb(236, 96, 56),
            Color::Rgb(231, 102, 0),
            Color::Rgb(221, 120, 0),
            Color::Rgb(209, 129, 0),
            Color::Rgb(171, 151, 0),
            Color::Rgb(111, 169, 3),
            Color::Rgb(70, 176, 51),
            Color::Rgb(17, 178, 84),
            Color::Rgb(0, 181, 116),
            Color::Rgb(0, 182, 162),
            Color::Rgb(0, 180, 208),
            Color::Rgb(0, 164, 239),
            Color::Rgb(55, 150, 255),
            Color::Rgb(157, 122, 247),
            Color::Rgb(206, 103, 204),
            Color::Rgb(255, 255, 255),
        ],
        dialog_bg: Color::Rgb(7, 54, 66),
        dialog_fg: Color::Rgb(131, 148, 150),
        dialog_border: Color::Rgb(147, 161, 161),
        menu_bg: Color::Rgb(7, 54, 66),
        menu_fg: Color::Rgb(131, 148, 150),
        menu_selected_bg: Color::Rgb(88, 110, 117),
        menu_selected_fg: Color::Rgb(253, 246, 227),
        menu_disabled_fg: Color::Rgb(88, 110, 117),
        sprite_multicolor_1: Color::Rgb(220, 50, 47),
        sprite_multicolor_2: Color::Rgb(38, 139, 210),
        charset_multicolor_1: Color::Rgb(203, 75, 22),
        charset_multicolor_2: Color::Rgb(133, 153, 0),
        highlight_fg: Color::Rgb(203, 75, 22),
        highlight_bg: Color::Rgb(7, 54, 66),
        error_fg: Color::Rgb(220, 50, 47),
        block_code_fg: Color::Rgb(38, 139, 210),
        block_scope_fg: Color::Rgb(108, 113, 196),
        block_data_byte_fg: Color::Rgb(42, 161, 152),
        block_data_word_fg: Color::Rgb(108, 113, 196),
        block_address_fg: Color::Rgb(181, 137, 0),
        block_petscii_text_fg: Color::Rgb(133, 153, 0),
        block_screencode_text_fg: Color::Rgb(203, 75, 22),
        block_lohi_fg: Color::Rgb(220, 50, 47),
        block_hilo_fg: Color::Rgb(211, 54, 130),
        block_external_file_fg: Color::Rgb(147, 161, 161),
        block_undefined_fg: Color::Rgb(88, 110, 117),
        block_splitter_fg: Color::Rgb(147, 161, 161),
        block_code_bg: Color::Rgb(0, 43, 54),
        block_scope_bg: Color::Rgb(0, 43, 54),
        block_data_byte_bg: Color::Rgb(0, 43, 54),
        block_data_word_bg: Color::Rgb(0, 43, 54),
        block_address_bg: Color::Rgb(0, 43, 54),
        block_petscii_text_bg: Color::Rgb(0, 43, 54),
        block_screencode_text_bg: Color::Rgb(0, 43, 54),
        block_lohi_bg: Color::Rgb(0, 43, 54),
        block_hilo_bg: Color::Rgb(0, 43, 54),
        block_external_file_bg: Color::Rgb(0, 43, 54),
        block_undefined_bg: Color::Rgb(0, 43, 54),
        block_splitter_bg: Color::Rgb(0, 43, 54),
        minimap_cursor_fg: Color::Rgb(255, 255, 255),
    }
}

// ---------------------------------------------------------------------------
// Config directory helpers
// ---------------------------------------------------------------------------

/// Returns the path to the user's config directory for theme files.
#[must_use]
fn user_config_dir() -> Option<PathBuf> {
    ProjectDirs::from("", "", "regenerator2000").map(|d| d.config_dir().to_path_buf())
}

/// Load all custom themes from the user's config directory.
///
/// Scans for files matching `theme-*.toml` and parses them.
fn load_custom_themes_from_dir(dir: &Path) -> Vec<Theme> {
    let mut themes = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return themes;
    };

    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(filename) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !filename.starts_with("theme-")
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        {
            continue;
        }
        match fs::read_to_string(&path) {
            Ok(content) => match toml::from_str::<ThemeFile>(&content) {
                Ok(tf) => {
                    log::info!("Loaded custom theme: {} from {path:?}", tf.name);
                    themes.push(tf.to_theme());
                }
                Err(e) => {
                    log::warn!("Failed to parse theme file {path:?}: {e}");
                }
            },
            Err(e) => {
                log::warn!("Failed to read theme file {path:?}: {e}");
            }
        }
    }

    themes
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Find a custom theme by name.
///
/// Returns `None` if no custom theme with the given name is loaded.
#[must_use]
pub fn find_custom_theme(name: &str) -> Option<Theme> {
    custom_themes().iter().find(|t| t.name == name).cloned()
}

/// Return the names of all loaded custom themes.
#[must_use]
pub fn custom_theme_names() -> Vec<String> {
    custom_themes().iter().map(|t| t.name.clone()).collect()
}

/// Access the lazily-initialized custom theme cache.
fn custom_themes() -> &'static [Theme] {
    CUSTOM_THEMES
        .get_or_init(|| {
            user_config_dir()
                .map(|dir| load_custom_themes_from_dir(&dir))
                .unwrap_or_default()
        })
        .as_slice()
}

/// Dump all built-in themes as TOML files into `dest_dir`.
///
/// Writes the embedded `theme-*.toml` files directly to the destination.
/// The directory is created if it does not exist.
///
/// # Errors
///
/// Returns an error if the directory cannot be created or if any file write fails.
pub fn dump_theme_files(dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)
        .with_context(|| format!("Failed to create directory {dest_dir:?}"))?;

    for file in THEMES_DIR.files() {
        let Some(filename) = file.path().file_name() else {
            continue;
        };
        let filename_str = filename.to_string_lossy();
        if !filename_str.starts_with("theme-") || !filename_str.ends_with(".toml") {
            continue;
        }
        let dest_path = dest_dir.join(filename);
        fs::write(&dest_path, file.contents())
            .with_context(|| format!("Failed to write {dest_path:?}"))?;
        println!("Wrote {dest_path:?}");
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_parse_hex_color_valid() {
        assert_eq!(parse_hex_color("#FF0000"), Some(Color::Rgb(255, 0, 0)));
        assert_eq!(parse_hex_color("00FF00"), Some(Color::Rgb(0, 255, 0)));
        assert_eq!(parse_hex_color("#0000ff"), Some(Color::Rgb(0, 0, 255)));
    }

    #[test]
    fn test_parse_hex_color_invalid() {
        assert_eq!(parse_hex_color("#FFF"), None);
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(parse_hex_color("#GGGGGG"), None);
    }

    #[test]
    fn test_color_to_hex_roundtrip() {
        let color = Color::Rgb(40, 42, 54);
        let hex = color_to_hex(color);
        assert_eq!(hex, "#282A36");
        assert_eq!(parse_hex_color(&hex), Some(color));
    }

    #[test]
    fn test_color_to_hex_named() {
        assert_eq!(color_to_hex(Color::Black), "#000000");
        assert_eq!(color_to_hex(Color::White), "#FFFFFF");
    }

    #[test]
    fn test_builtin_themes_load() {
        let themes = builtin_themes();
        assert_eq!(themes.len(), 9, "Should have 9 built-in themes");
    }

    #[test]
    fn test_builtin_theme_names() {
        let names = builtin_theme_names();
        assert_eq!(names.len(), 9, "Should have 9 built-in theme names");
        assert_eq!(names[0], "Solarized Dark");
        assert_eq!(names[2], "Dracula");
    }

    #[test]
    fn test_find_builtin_theme() {
        let dracula = find_builtin_theme("Dracula").expect("Dracula built-in theme must exist");
        assert_eq!(dracula.name, "Dracula");
        assert_eq!(dracula.background, Color::Rgb(40, 42, 54));
    }

    #[test]
    fn test_theme_file_from_theme_roundtrip() {
        let original = find_builtin_theme("Dracula").expect("Dracula built-in theme must exist");
        let tf = ThemeFile::from_theme(&original);
        let restored = tf.to_theme();

        assert_eq!(restored.name, original.name);
        assert_eq!(restored.background, original.background);
        assert_eq!(restored.foreground, original.foreground);
        assert_eq!(restored.mnemonic, original.mnemonic);
        assert_eq!(restored.hex_color_palette, original.hex_color_palette);
    }

    #[test]
    fn test_all_builtin_themes_roundtrip() {
        let themes = builtin_themes();

        for theme in themes {
            let tf = ThemeFile::from_theme(theme);
            let toml_str = toml::to_string_pretty(&tf)
                .expect("serializing built-in ThemeFile to TOML should succeed");
            let parsed: ThemeFile = toml::from_str(&toml_str)
                .expect("deserializing serialized built-in ThemeFile TOML should succeed");
            let restored = parsed.to_theme();

            assert_eq!(
                restored.name, theme.name,
                "Name mismatch for {}",
                theme.name
            );
            assert_eq!(
                restored.background, theme.background,
                "Background mismatch for {}",
                theme.name
            );
            assert_eq!(
                restored.foreground, theme.foreground,
                "Foreground mismatch for {}",
                theme.name
            );
            assert_eq!(
                restored.border_active, theme.border_active,
                "Border active mismatch for {}",
                theme.name
            );
        }
    }

    #[test]
    fn test_partial_theme_with_base() {
        let toml_str = r##"
name = "Custom Green"
base = "Dracula"
background = "#001100"
foreground = "#33FF33"
"##;
        let tf: ThemeFile =
            toml::from_str(toml_str).expect("valid partial theme TOML should parse");
        let theme = tf.to_theme();

        assert_eq!(theme.name, "Custom Green");
        assert_eq!(theme.background, Color::Rgb(0, 17, 0));
        assert_eq!(theme.foreground, Color::Rgb(51, 255, 51));
        // Inherited from Dracula
        let dracula = find_builtin_theme("Dracula").expect("Dracula built-in theme must exist");
        assert_eq!(theme.mnemonic, dracula.mnemonic);
        assert_eq!(theme.border_active, dracula.border_active);
    }

    #[test]
    fn test_partial_theme_default_base() {
        let toml_str = r##"
name = "Minimal"
background = "#112233"
"##;
        let tf: ThemeFile =
            toml::from_str(toml_str).expect("valid minimal theme TOML should parse");
        let theme = tf.to_theme();

        assert_eq!(theme.name, "Minimal");
        assert_eq!(theme.background, Color::Rgb(17, 34, 51));
        // Everything else inherited from Solarized Dark (default)
        let dark =
            find_builtin_theme("Solarized Dark").expect("Solarized Dark built-in theme must exist");
        assert_eq!(theme.foreground, dark.foreground);
        assert_eq!(theme.hex_color_palette, dark.hex_color_palette);
        assert_eq!(theme.minimap_cursor_fg, dark.minimap_cursor_fg);
        assert_eq!(default_fallback_theme(), dark);
    }

    #[test]
    fn test_dump_and_reload_themes() {
        let dir = env::temp_dir().join(format!(
            "r2000_theme_test_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos())
        ));

        dump_theme_files(&dir).expect("dumping built-in theme files should succeed");

        // Verify files were created
        let entries: Vec<_> = fs::read_dir(&dir)
            .expect("reading dumped theme directory should succeed")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 9, "Should dump 9 built-in themes");

        // Load them back and verify
        let loaded = load_custom_themes_from_dir(&dir);
        assert_eq!(loaded.len(), 9, "Should load 9 themes back");

        // Cleanup
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_hex_color_rejects_multibyte_utf8_without_panicking() {
        assert_eq!(parse_hex_color("#€123"), None);
        assert_eq!(parse_hex_color("€123"), None);
        assert_eq!(parse_hex_color("#éé12"), None);
        assert_eq!(
            parse_hex_color("#12ABcd"),
            Some(Color::Rgb(0x12, 0xAB, 0xCD))
        );
    }
}
