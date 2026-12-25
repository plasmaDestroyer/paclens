//! Terminal-native ink and paper. Only focus, outcomes and warnings carry colour.
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;

use crate::config::ColorTheme;
use crate::glyphs::{ASCII, Glyphs, UNICODE};

// Retain the same insets for titles, scroll counters and the PTY, without boxes.
fn section(rule: &'static str) -> border::Set<'static> {
    border::Set {
        horizontal_top: rule,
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
    /// Pick a theme from the config value and the `--no-color` flag. `--no-color`
    /// always wins, as does `color_theme = "none"`. `dark` and `light` are one
    /// palette: ANSI named colours, resolved by the terminal's own scheme.
    pub fn resolve(theme: ColorTheme, no_color: bool) -> Self {
        if no_color || theme == ColorTheme::None {
            Self::none()
        } else {
            Self::dark()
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
        self.success.fg.is_some()
    }

    /// The colour palette.
    pub fn dark() -> Self {
        Theme {
            border_set: section(UNICODE.rule),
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
            key: Style::new().fg(Color::Cyan),
            focus: Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        }
    }

    pub fn none() -> Self {
        Theme {
            border_set: section(ASCII.rule),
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
        assert_eq!(t.border_set.horizontal_top, "-");
    }

    #[test]
    fn colored_themes_use_unicode() {
        let t = Theme::resolve(ColorTheme::Dark, false);
        assert_eq!(t.glyphs.available, "●");
        assert_eq!(t.border_set.horizontal_top, UNICODE.rule);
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
