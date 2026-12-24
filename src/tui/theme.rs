//! The single home for all colors, borders, and glyphs (CLAUDE.md convention:
//! "colors live only in `src/tui/theme.rs`").
//!
//! Design intent (chosen with the user): minimal, not a branded palette. We lean
//! on the terminal's own foreground/background and ANSI palette so the dashboard
//! adapts to whatever theme the user runs. Secondary text is dimmed, emphasis is
//! bold, and a single restrained accent marks the one number that matters
//! (pending updates). `--no-color` (or `color_theme = "none"`) drops all color
//! and switches to ASCII box drawing and ASCII glyphs.

use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;

use crate::config::{ColorTheme, Look};
use crate::glyphs::{ASCII, Glyphs, UNICODE};

/// ASCII box-drawing set for the no-color path.
const ASCII_BORDER: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

/// A resolved set of styles, borders, and glyphs for one render pass.
#[derive(Debug, Clone)]
pub struct Theme {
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
    pub look: Look,
    indexed: bool,
}

impl Theme {
    /// Pick a theme from the config value and the `--no-color` flag. `--no-color`
    /// always wins, as does `color_theme = "none"`. `dark` and `light` are one
    /// palette: ANSI named colours, resolved by the terminal's own scheme.
    /// `look` needs colour, so the no-color path ignores it.
    pub fn resolve(theme: ColorTheme, no_color: bool, look: Look) -> Self {
        if no_color || theme == ColorTheme::None {
            Self::none()
        } else {
            let mut t = Self::dark().with_look(look);
            t.indexed = std::env::var("TERM")
                .is_ok_and(|term| term.contains("256color") || term.contains("direct"))
                || std::env::var("COLORTERM")
                    .is_ok_and(|s| matches!(s.as_str(), "truecolor" | "24bit"));
            t
        }
    }

    /// The colour palette, dressed as `look` (#39).
    pub fn with_look(&self, look: Look) -> Self {
        let mut t = Theme {
            look,
            indexed: self.indexed,
            ..Self::dark()
        };
        if look == Look::Plain {
            return t;
        }
        // Faint is for strokes only. It can all but disappear on light paper.
        t.dim = t.primary;
        t.key = t.focus;
        t.header = t.title;
        t.pane_title = t.title;
        t.unavailable = t.primary;
        if look == Look::Bars {
            // Keep the same insets as a box, including on small terminals.
            t.border_set = border::Set {
                horizontal_top: crate::glyphs::TRACK,
                horizontal_bottom: " ",
                vertical_left: " ",
                vertical_right: " ",
                top_left: " ",
                top_right: " ",
                bottom_left: " ",
                bottom_right: " ",
            };
            t.title = t.title.fg(Color::Magenta);
            t.header = t.header.add_modifier(Modifier::UNDERLINED);
            t.selected = t.focus.add_modifier(Modifier::UNDERLINED);
        } else {
            t.border_set = border::PLAIN;
            // Reverse uses the user's background for the letters.
            let filled = t.title.add_modifier(Modifier::REVERSED);
            t.title = filled.fg(Color::Magenta);
            t.pane_title = filled;
            t.selected = filled.fg(Color::Cyan);
            t.key = t.selected;
        }
        t
    }

    /// Does this theme carry colour at all? Without it there are no looks.
    pub fn has_looks(&self) -> bool {
        self.success.fg.is_some()
    }

    /// The colour that names a source, so its rows are recognised before they
    /// are read. Mid tones, legible on dark and on light; none of them is one
    /// of the four that carry a meaning.
    pub fn source(&self, id: &str) -> Style {
        if self.look == Look::Plain {
            return Style::new();
        }
        if !self.indexed {
            // Limited palettes keep the native/helper distinction and leave
            // the other names in the default ink. Status hues stay reserved.
            return match id {
                "pacman" => self.primary.fg(Color::Blue),
                "aur" => self.primary.fg(Color::Magenta),
                _ => self.primary,
            };
        }
        let hue = match id {
            "pacman" => 32,
            "aur" => 135,
            "flatpak" => 30,
            "cargo" => 166,
            "rustup" => 95,
            "brew" => 130,
            "uv" => 99,
            "pipx" => 67,
            "gobin" => 31,
            "npm" => 162,
            "fwupd" => 103,
            _ => return Style::new(),
        };
        Style::new().fg(Color::Indexed(hue))
    }

    /// The colour palette.
    pub fn dark() -> Self {
        Theme {
            border_set: border::ROUNDED,
            glyphs: UNICODE,
            title: Style::new()
                .add_modifier(Modifier::BOLD)
                .remove_modifier(Modifier::DIM),
            primary: Style::new(),
            dim: Style::new().add_modifier(Modifier::DIM),
            accent: Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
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
            key: Style::new().add_modifier(Modifier::BOLD),
            focus: Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            look: Look::Plain,
            indexed: true,
        }
    }

    pub fn none() -> Self {
        Theme {
            border_set: ASCII_BORDER,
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
            focus: Style::new().add_modifier(Modifier::REVERSED),
            look: Look::Plain,
            indexed: false,
        }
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
        assert_eq!(
            Theme::resolve(ColorTheme::Dark, true, Look::Solid)
                .glyphs
                .available,
            "*"
        );
        assert_eq!(
            Theme::resolve(ColorTheme::Light, true, Look::Plain)
                .glyphs
                .available,
            "*"
        );
    }

    #[test]
    fn none_theme_value_uses_the_ascii_path() {
        let t = Theme::resolve(ColorTheme::None, false, Look::Solid);
        assert_eq!(t.glyphs.available, "*");
        assert_eq!(t.border_set.top_left, "+");
    }

    #[test]
    fn colored_themes_use_unicode() {
        let t = Theme::resolve(ColorTheme::Dark, false, Look::Plain);
        assert_eq!(t.glyphs.available, "●");
        assert_eq!(t.border_set.top_left, border::ROUNDED.top_left);
        assert_eq!(
            Theme::resolve(ColorTheme::Light, false, Look::Plain)
                .glyphs
                .available,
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
    fn source_hues_are_distinct_in_the_two_alternate_looks() {
        let ids = [
            "pacman", "aur", "flatpak", "cargo", "rustup", "brew", "uv", "pipx", "gobin", "npm",
            "fwupd",
        ];
        assert_eq!(Theme::dark().source("aur").fg, None);
        assert_eq!(Theme::none().source("aur").fg, None);
        for look in [Look::Bars, Look::Solid] {
            let t = Theme::dark().with_look(look);
            let hues: std::collections::HashSet<_> = ids.iter().map(|i| t.source(i).fg).collect();
            assert_eq!(hues.len(), ids.len(), "one each");
            assert!(!hues.contains(&None));
        }
    }

    #[test]
    fn limited_palette_stays_limited_when_cycling() {
        let mut t = Theme::dark();
        t.indexed = false;
        for look in [Look::Bars, Look::Solid] {
            let t = t.with_look(look);
            assert_eq!(t.source("pacman").fg, Some(Color::Blue));
            assert_eq!(t.source("aur").fg, Some(Color::Magenta));
            assert_eq!(t.source("flatpak").fg, None);
        }
    }

    #[test]
    fn a_filled_style_never_names_its_text_colour() {
        let t = Theme::dark().with_look(Look::Solid);
        for style in [t.title, t.pane_title, t.selected] {
            assert!(style.add_modifier.contains(Modifier::REVERSED));
            assert_eq!(style.bg, None, "it would fix the text to one scheme");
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
