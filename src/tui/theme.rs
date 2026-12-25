//! Terminal-native ink and paper. Only focus, outcomes and warnings carry colour.
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;

use crate::config::ColorTheme;
use crate::glyphs::{ASCII, Glyphs, UNICODE};

// From the upstream Catppuccin, Rosé Pine, Everforest, Gruvbox, Nord,
// Kanagawa and Flexoki palettes. Adjusted accents for text contrast.
// Columns: background, selected row, line, text, dim, focus, warning, ok, error.
#[rustfmt::skip]
fn palette(name:&str)->Option<[u32;9]>{
    Some(match name {
        "catppuccin-mocha"  => [0x1e1e2e, 0x313244, 0x585b70, 0xcdd6f4, 0xa6adc8, 0xb4befe, 0xfab387, 0xa6e3a1, 0xf38ba8],
        "rose-pine"         => [0x191724, 0x403d52, 0x524f67, 0xe0def4, 0x908caa, 0xebbcba, 0xf6c177, 0x9ccfd8, 0xeb6f92],
        "everforest"        => [0x2d353b, 0x475258, 0x56635f, 0xd3c6aa, 0x9da9a0, 0x7fbbb3, 0xdbbc7f, 0xa7c080, 0xe67e80],
        "gruvbox"           => [0x282828, 0x3c3836, 0x665c54, 0xebdbb2, 0xa89984, 0xfe8019, 0xfabd2f, 0xb8bb26, 0xfb4934],
        "nord"              => [0x2e3440, 0x434c5e, 0x4c566a, 0xe5e9f0, 0x81a1c1, 0x88c0d0, 0xebcb8b, 0xa3be8c, 0xd57780],
        "kanagawa"          => [0x1f1f28, 0x363646, 0x54546d, 0xdcd7ba, 0x938aa9, 0x7e9cd8, 0xe6c384, 0x98bb6c, 0xe46876],
        "flexoki-dark"      => [0x1c1b1a, 0x343331, 0x575653, 0xcecdc3, 0x9f9d96, 0xec8b49, 0xdfb431, 0xa0af54, 0xe8705f],
        "catppuccin-latte"  => [0xeff1f5, 0xccd0da, 0x9ca0b0, 0x4c4f69, 0x5c5f77, 0x8839ef, 0xa84300, 0x2c701e, 0xd20f39],
        "gruvbox-light"     => [0xfbf1c7, 0xebdbb2, 0xa89984, 0x3c3836, 0x665c54, 0x076678, 0x8f5902, 0x5f5b08, 0x9d0006],
        "flexoki-light"     => [0xfffcf0, 0xe6e4d9, 0xb7b5ac, 0x282726, 0x6f6e69, 0x9d4310, 0x8e6b01, 0x536907, 0xaf3029],
        _ => return None,
    })
}

pub fn truecolor(value: Option<&str>) -> bool {
    matches!(value, Some("truecolor" | "24bit"))
}

pub const ASCII_BORDER: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

// Retain the same insets for titles, scroll counters and the PTY, without boxes.
fn section() -> border::Set<'static> {
    border::Set {
        horizontal_top: " ",
        horizontal_bottom: " ",
        vertical_left: " ",
        vertical_right: " ",
        top_left: " ",
        top_right: " ",
        bottom_left: " ",
        bottom_right: " ",
    }
}

/// A resolved set of styles, borders, and glyphs for one render pass.
#[derive(Debug, Clone)]
pub struct Theme {
    pub choice: ColorTheme,
    pub border_set: border::Set<'static>,
    pub glyphs: Glyphs,
    /// Bold title text ("paclens · dashboard").
    pub title: Style,
    /// Default body text.
    pub primary: Style,
    /// Secondary / meta text (timestamps, footer hints).
    pub dim: Style,
    /// The one number that matters: pending updates.
    pub accent: Style,
    /// A source is available.
    pub success: Style,
    /// A source is unavailable (muted, not alarming).
    pub unavailable: Style,
    /// A failed step / error (alarming, sparingly used).
    pub error: Style,
    /// Border lines.
    pub border: Style,
    /// The selected table row.
    pub selected: Style,
    /// The table header row.
    pub header: Style,
    /// The title of an inner pane.
    pub pane_title: Style,
    /// A key in a hint line.
    pub key: Style,
    /// The border of the pane the keys go to.
    pub focus: Style,
}

impl Theme {
    pub fn resolve(theme: ColorTheme, no_color: bool) -> Self {
        if no_color || theme == ColorTheme::None {
            return Self::none();
        }
        let ColorTheme::Named(name) = theme else {
            return Self::dark();
        };
        let Some(colors) = palette(name) else {
            return Self::dark();
        };
        let [bg, row, line, text, dim, focus, warn, ok, err] =
            colors.map(|n| Color::Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8));
        let bold = Style::new().fg(text).add_modifier(Modifier::BOLD);
        let secondary = Style::new().fg(dim);
        Self {
            choice: theme,
            border_set: section(),
            glyphs: UNICODE,
            title: bold,
            primary: Style::new().fg(text).bg(bg),
            dim: secondary,
            unavailable: secondary,
            accent: Style::new().fg(warn),
            success: Style::new().fg(ok),
            error: Style::new().fg(err),
            border: Style::new().fg(line),
            selected: Style::new().fg(text).bg(row).remove_modifier(Modifier::DIM),
            header: bold,
            pane_title: bold,
            key: Style::new().fg(focus),
            focus: bold.fg(focus),
        }
    }

    pub fn for_terminal(choice: ColorTheme, no_color: bool, rgb: bool) -> Self {
        if !rgb && matches!(choice, ColorTheme::Named(_)) {
            Self::resolve(ColorTheme::Terminal, no_color)
        } else {
            Self::resolve(choice, no_color)
        }
    }

    pub fn divider(&self) -> border::Set<'static> {
        border::Set {
            vertical_left: if self.colored() {
                border::PLAIN.vertical_left
            } else {
                "|"
            },
            ..self.border_set
        }
    }

    pub fn badge(&self) -> Style {
        self.focus.add_modifier(Modifier::REVERSED)
    }

    pub fn colored(&self) -> bool {
        self.choice != ColorTheme::None
    }

    /// The colour palette.
    pub fn dark() -> Self {
        Theme {
            choice: ColorTheme::Terminal,
            border_set: section(),
            glyphs: UNICODE,
            title: Style::new()
                .add_modifier(Modifier::BOLD)
                .remove_modifier(Modifier::DIM),
            primary: Style::new(),
            dim: Style::new().add_modifier(Modifier::DIM),
            accent: Style::new().fg(Color::Yellow),
            success: Style::new().fg(Color::Green),
            unavailable: Style::new().add_modifier(Modifier::DIM),
            error: Style::new().fg(Color::Red),
            border: Style::new().add_modifier(Modifier::DIM),
            // Focused row: a distinct hue from accent (updates) and success
            // (available) so the three never blur, plus the `▶` pointer. No
            // reverse-video in colored mode.
            selected: Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            header: Style::new().add_modifier(Modifier::BOLD),
            pane_title: Style::new()
                .add_modifier(Modifier::BOLD)
                .remove_modifier(Modifier::DIM),
            key: Style::new().fg(Color::Cyan),
            focus: Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        }
    }

    pub fn none() -> Self {
        Theme {
            choice: ColorTheme::None,
            border_set: section(),
            glyphs: ASCII,
            title: Style::new().add_modifier(Modifier::BOLD),
            primary: Style::new(),
            dim: Style::new(),
            accent: Style::new().add_modifier(Modifier::BOLD),
            success: Style::new(),
            unavailable: Style::new(),
            error: Style::new().add_modifier(Modifier::BOLD),
            border: Style::new(),
            selected: Style::new().add_modifier(Modifier::REVERSED),
            header: Style::new().add_modifier(Modifier::BOLD),
            pane_title: Style::new().add_modifier(Modifier::BOLD),
            key: Style::new().add_modifier(Modifier::BOLD),
            focus: Style::new().add_modifier(Modifier::BOLD),
        }
    }
}

/// Preview changes only the rendered theme. Keep the starting choice until
/// the config write succeeds, so even a failed save can still be cancelled.
pub struct Picker {
    original: ColorTheme,
    pub index: usize,
    pub rgb: bool,
    pub disabled: Option<&'static str>,
    pub failed: bool,
}
impl Picker {
    pub fn open(theme: &Theme, rgb: bool, configured: ColorTheme) -> Self {
        let disabled = if theme.colored() {
            None
        } else if configured == ColorTheme::None {
            Some("color_theme = none")
        } else {
            Some("NO_COLOR or --no-color")
        };
        Self {
            original: theme.choice,
            index: ColorTheme::CHOICES
                .iter()
                .position(|name| ColorTheme::parse(name) == Some(theme.choice))
                .unwrap_or(0),
            rgb,
            disabled,
            failed: false,
        }
    }
    /// Return true to close the picker.
    pub fn handle(
        &mut self,
        key: super::input::ThemeKey,
        theme: &mut Theme,
        path: Option<&std::path::Path>,
    ) -> bool {
        use super::input::ThemeKey::*;
        if self.disabled.is_some() {
            return true;
        }
        let names = ColorTheme::CHOICES;
        match key {
            Cancel => {
                *theme = Theme::resolve(self.original, false);
                return true;
            }
            Save => {
                let setting = ("general", "color_theme", names[self.index].into());
                self.failed = !path.is_some_and(|p| crate::config::save(p, &[setting]).is_ok());
                return !self.failed;
            }
            Previous => self.index = (self.index + names.len() - 1) % names.len(),
            Next => self.index = (self.index + 1) % names.len(),
        }
        self.failed = false;
        *theme = Theme::for_terminal(
            ColorTheme::parse(names[self.index]).unwrap_or_default(),
            false,
            self.rgb,
        );
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `resolve` is asserted via the one observable difference between the no-color
    // path and the colored path: ASCII vs Unicode glyphs/borders. (dark and light
    // share an adaptive palette by design, so they are deliberately the same.)

    #[test]
    fn no_color_flag_forces_the_ascii_path_over_any_theme() {
        assert_eq!(Theme::resolve(ColorTheme::Dark, true).glyphs.available, "*");
        assert_eq!(
            Theme::resolve(ColorTheme::Light, true).glyphs.available,
            "*"
        );
    }

    #[test]
    fn none_theme_value_uses_the_ascii_path() {
        let t = Theme::resolve(ColorTheme::None, false);
        assert_eq!(t.glyphs.available, "*");
        assert_eq!(t.border_set.horizontal_top, " ");
    }

    #[test]
    fn colored_themes_use_unicode() {
        let t = Theme::resolve(ColorTheme::Dark, false);
        assert_eq!(t.glyphs.available, "●");
        assert_eq!(t.border_set.horizontal_top, " ");
        assert_eq!(
            Theme::resolve(ColorTheme::Light, false).glyphs.available,
            "●"
        );
    }

    #[test]
    fn none_uses_ascii_glyphs_and_colored_uses_unicode() {
        assert_eq!(Theme::none().glyphs.available, "*");
        assert_eq!(Theme::dark().glyphs.available, "●");
        assert_eq!(Theme::none().glyphs.pointer, "> ");
        assert_eq!(Theme::dark().glyphs.pointer, "▶ ");
    }

    #[test]
    fn colored_theme_assigns_a_distinct_hue_per_meaning() {
        let t = Theme::dark();
        // Each meaning gets its own suitable color, and no two collide.
        assert_eq!(t.accent.fg, Some(Color::Yellow)); // pending updates
        assert_eq!(t.success.fg, Some(Color::Green)); // available
        assert_eq!(t.selected.fg, Some(Color::Cyan)); // focused row
        assert_eq!(t.error.fg, Some(Color::Red)); // failed step
        assert_ne!(t.accent.fg, t.success.fg);
        assert_ne!(t.accent.fg, t.selected.fg);
        assert_ne!(t.success.fg, t.selected.fg);
        assert_ne!(t.error.fg, t.accent.fg);
        assert_ne!(t.error.fg, t.success.fg);
    }

    #[test]
    fn selection_uses_terminal_ink_and_has_a_pointer() {
        for t in [Theme::dark(), Theme::none()] {
            assert_eq!(t.selected.bg, None);
            assert!(!t.glyphs.pointer.trim().is_empty());
        }
    }

    #[test]
    fn no_color_path_carries_no_hues() {
        let t = Theme::none();
        assert_eq!(t.accent.fg, None);
        assert_eq!(t.success.fg, None);
        assert_eq!(t.selected.fg, None);
        assert_eq!(t.error.fg, None);
    }
}

#[cfg(test)]
mod palettes {
    use super::*;
    fn luminance(value: u32) -> f64 {
        let channel = |shift: u32| {
            let v = f64::from((value >> shift) & 255) / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
    #[test]
    fn names_are_unique_and_readable() {
        assert_eq!(ColorTheme::CHOICES.len(), 11);
        for (i, &name) in ColorTheme::CHOICES.iter().enumerate() {
            assert!(!ColorTheme::CHOICES[..i].contains(&name));
            let choice = ColorTheme::parse(name).unwrap();
            assert_eq!(Theme::resolve(choice, false).choice, choice);
            assert_eq!(
                Theme::for_terminal(choice, false, false).choice,
                ColorTheme::Terminal
            );
            assert_eq!(
                Theme::for_terminal(choice, true, true).choice,
                ColorTheme::None
            );
            if i == 0 {
                continue;
            }
            let colors = palette(name).unwrap();
            let bg = luminance(colors[0]) + 0.05;
            for &value in &colors[3..] {
                let fg = luminance(value) + 0.05;
                assert!(fg.max(bg) / fg.min(bg) >= 4.0, "{name} {value:x}");
            }
        }
    }
    #[test]
    fn only_explicit_truecolor_enables_rgb() {
        assert!(truecolor(Some("truecolor")) && truecolor(Some("24bit")));
        assert!(!truecolor(None) && !truecolor(Some("256color")));
    }
}

#[cfg(test)]
mod picker_tests {
    use super::*;
    use crate::tui::input::ThemeKey::*;
    #[test]
    fn preview_can_be_cancelled_or_saved() {
        let dir = std::env::temp_dir().join(format!("paclens-theme-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("config.toml");
        let mut t = Theme::dark();
        let mut p = Picker::open(&t, true, t.choice);
        assert!(!p.handle(Next, &mut t, Some(&file)));
        assert_eq!(t.choice, ColorTheme::Named("catppuccin-mocha"));
        assert!(p.handle(Cancel, &mut t, Some(&file)));
        assert_eq!(t.choice, ColorTheme::Terminal);
        assert!(!file.exists());
        let mut p = Picker::open(&t, true, t.choice);
        p.handle(Previous, &mut t, Some(&file));
        assert!(!p.handle(Save, &mut t, None));
        assert!(p.failed);
        assert!(p.handle(Save, &mut t, Some(&file)));
        assert_eq!(
            crate::config::load(Some(&file))
                .unwrap()
                .config
                .general
                .color_theme(),
            ColorTheme::Named("flexoki-light")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn forced_ascii_cannot_be_overridden() {
        let mut t = Theme::none();
        for config in [ColorTheme::None, ColorTheme::Terminal] {
            let mut p = Picker::open(&t, true, config);
            assert!(p.disabled.is_some());
            assert!(p.handle(Next, &mut t, None));
            assert_eq!(t.choice, ColorTheme::None);
        }
    }
}
