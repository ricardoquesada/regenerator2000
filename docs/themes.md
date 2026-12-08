---
icon: material/palette-outline
description: Preview the built-in 24-bit color themes and build partial or custom TOML palettes for Regenerator 2000.
---

# Themes

Regenerator 2000 ships with **built-in 24-bit color themes**. Switch themes anytime in **File → Settings** (++alt+p++ or ++ctrl+comma++).

## Built-in Themes

=== "Dracula (Default)"

    Dark slate background with purple, pink, and cyan highlights.

    ![Dracula](theme_dracula.png)

=== "Solarized Dark"

    Low-contrast dark Solarized palette.

    ![Solarized Dark](theme_solarized_dark.png){ loading=lazy }

=== "Solarized Light"

    Light Solarized palette for bright rooms.

    ![Solarized Light](theme_solarized_light.png){ loading=lazy }

=== "Gruvbox Dark"

    Warm dark tones with orange, yellow, and aqua highlights.

    ![Gruvbox Dark](theme_gruvbox_dark.png){ loading=lazy }

=== "Gruvbox Light"

    Warm paper background with earthy tones.

    ![Gruvbox Light](theme_gruvbox_light.png){ loading=lazy }

=== "Monokai"

    Dark background with high-contrast colors.

    ![Monokai](theme_monokai.png){ loading=lazy }

=== "Nord"

    Low-contrast dark palette with cool blue tones.

    ![Nord](theme_nord.png){ loading=lazy }

=== "Catppuccin Mocha"

    Dark background with warm pastel colors.

    ![Catppuccin Mocha](theme_catppuccin_mocha.png){ loading=lazy }

=== "Catppuccin Latte"

    Light daytime palette with pastel highlights.

    ![Catppuccin Latte](theme_catppuccin_latte.png){ loading=lazy }

### Switching Themes

Open **File → Settings** (++alt+p++ or ++ctrl+comma++) and select **Theme**. Press ++left++ / ++right++ (or `h`/`l`) to preview, or ++enter++ to pick from the list (`j`/`k` and scroll wheel move). Regenerator 2000 saves your choice globally.

!!! tip "True-Color Terminal Recommended"

    All themes use 24-bit RGB colors. See [Recommended Terminals](install.md#recommended-terminals) for terminal support.

---

## Custom Themes

Add `theme-*.toml` files to your configuration directory to override or add palettes:

--8<-- "config_dir.md"

### Creating a Custom Theme

1.  Dump all built-in themes to use as starting points:

    === "macOS"

        ```bash
        regenerator2000 --dump-theme-files ~/Library/Application\ Support/regenerator2000/
        ```

    === "Linux"

        ```bash
        regenerator2000 --dump-theme-files ~/.config/regenerator2000/
        ```

    === "Windows (PowerShell)"

        ```powershell
        regenerator2000.exe --dump-theme-files $env:APPDATA\regenerator2000\config\
        ```

2.  Create a partial override or full theme. Any omitted color key inherits from `base`:

    ```toml title="theme-green_screen.toml"
    name = "Green Screen"          # (1)!
    base = "Solarized Dark"        # (2)!
    background = "#003300"         # (3)!
    foreground = "#33FF33"
    border_active = "#33FF33"
    border_inactive = "#116611"
    ```

    1. **Required.** Display name in **Settings → Theme**. Reuse a built-in name to override it.
    2. Optional fallback theme for unspecified keys (defaults to `"Solarized Dark"`).
    3. All color values use `"#RRGGBB"` 24-bit hex strings.

3.  Restart Regenerator 2000 and pick **Green Screen** in **Settings → Theme**.

/// details | All 62 Theme Color Fields & `hex_color_palette`
type: info

Every key below accepts a `"#RRGGBB"` hex string (except `hex_color_palette`, an optional 18-entry array of `"#RRGGBB"` strings for the Hexdump color map):

| Category                | Fields                                                                                                                                                                                                                                                                         |
| :---------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Base & Chrome**       | `background`, `foreground`, `border_active`, `border_inactive`, `selection_bg`, `selection_fg`, `block_selection_bg`, `block_selection_fg`, `status_bar_bg`, `status_bar_fg`, `minimap_cursor_fg`                                                                              |
| **Disassembly**         | `address`, `bytes`, `mnemonic`, `operand`, `label`, `label_def`, `comment`, `arrow`, `collapsed_block`, `collapsed_block_bg`                                                                                                                                                   |
| **Hex & Graphics**      | `hex_bytes`, `hex_ascii`, `sprite_multicolor_1`, `sprite_multicolor_2`, `charset_multicolor_1`, `charset_multicolor_2`, `hex_color_palette`                                                                                                                                    |
| **Dialogs & Menus**     | `dialog_bg`, `dialog_fg`, `dialog_border`, `menu_bg`, `menu_fg`, `menu_selected_bg`, `menu_selected_fg`, `menu_disabled_fg`                                                                                                                                                    |
| **Highlights**          | `highlight_fg`, `highlight_bg`, `error_fg`                                                                                                                                                                                                                                     |
| **Block Types (fg/bg)** | `block_code_*`, `block_scope_*`, `block_data_byte_*`, `block_data_word_*`, `block_address_*`, `block_petscii_text_*`, `block_screencode_text_*`, `block_lohi_*`, `block_hilo_*`, `block_external_file_*`, `block_undefined_*`, `block_splitter_*` _(each has `_fg` and `_bg`)_ |

///
