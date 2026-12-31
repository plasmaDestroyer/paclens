use crossterm::style::{Color, StyledContent, Stylize};

use crate::config::ColorTheme;
use crate::glyphs::{self, Glyphs};

#[derive(Clone)]
pub struct Styles {
    color: bool,
    glyphs: Glyphs,
}

impl Styles {
    /// Piping drops the color but keeps the Unicode glyphs; only an explicit plain setting gives
    /// ASCII.
    pub fn resolve(no_color: bool, theme: ColorTheme, is_tty: bool) -> Self {
        let force_plain = no_color || theme == ColorTheme::None;
        let color = !force_plain && is_tty;
        let glyphs = if force_plain {
            glyphs::ASCII
        } else {
            glyphs::UNICODE
        };
        Styles { color, glyphs }
    }

    /// Callers that draw their own symbols must pick ASCII stand-ins too.
    pub fn plain(&self) -> bool {
        self.glyphs == glyphs::ASCII
    }

    pub fn colored(&self) -> bool {
        self.color
    }

    pub fn share(&self, s: &str) -> String {
        self.paint(s, |t| t.with(Color::Cyan))
    }

    pub fn bullet(&self) -> &'static str {
        self.glyphs.bullet
    }

    pub fn arrow(&self) -> &'static str {
        self.glyphs.arrow
    }

    pub fn check(&self) -> &'static str {
        self.glyphs.check
    }

    pub fn cross(&self) -> &'static str {
        self.glyphs.cross
    }

    /// (branch, last, pipe, blank)
    pub fn tree_glyphs(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        let g = &self.glyphs;
        (g.tree_branch, g.tree_last, g.tree_pipe, g.tree_blank)
    }

    fn paint(&self, text: &str, style: impl FnOnce(String) -> StyledContent<String>) -> String {
        if self.color {
            style(text.to_string()).to_string()
        } else {
            text.to_string()
        }
    }

    pub fn title(&self, s: &str) -> String {
        self.paint(s, |t| t.bold())
    }

    pub fn dim(&self, s: &str) -> String {
        self.paint(s, |t| t.dim())
    }

    pub fn summary_ok(&self, s: &str) -> String {
        self.paint(s, |t| t.green().bold())
    }

    pub fn summary_updates(&self, s: &str) -> String {
        self.paint(s, |t| t.yellow().bold())
    }

    /// Takes padded text, because escape codes would break the column width.
    pub fn updates_count(&self, padded: &str, count: usize) -> String {
        if count > 0 {
            self.paint(padded, |t| t.yellow().bold())
        } else {
            self.dim(padded)
        }
    }

    pub fn available(&self) -> String {
        let text = format!("{} ok", self.glyphs.available);
        self.paint(&text, |t| t.green())
    }

    pub fn unavailable(&self) -> String {
        self.unavailable_because("not found")
    }

    pub fn unavailable_because(&self, reason: &str) -> String {
        let text = format!("{} {reason}", self.glyphs.unavailable);
        self.dim(&text)
    }

    pub fn warned(&self, state: &str) -> String {
        let text = format!("{} {state}", self.glyphs.warning);
        self.paint(&text, |t| t.yellow().bold())
    }

    pub fn success(&self, s: &str) -> String {
        self.paint(s, |t| t.green())
    }

    pub fn error(&self, s: &str) -> String {
        self.paint(s, |t| t.red().bold())
    }

    pub fn warn(&self, s: &str) -> String {
        self.paint(s, |t| t.yellow().bold())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Styles {
        Styles::resolve(true, ColorTheme::Dark, true)
    }

    fn colored() -> Styles {
        Styles::resolve(false, ColorTheme::Dark, true)
    }

    const ESC: char = '\u{1b}';

    #[test]
    fn no_color_returns_plain_text() {
        let s = plain();
        assert_eq!(s.title("paclens"), "paclens");
        assert_eq!(s.error("error:"), "error:");
        assert_eq!(s.warn("warning:"), "warning:");
        assert_eq!(s.summary_ok("up to date"), "up to date");
        assert_eq!(s.updates_count("  0", 0), "  0");
        assert_eq!(s.updates_count("  3", 3), "  3");
        assert_eq!(s.available(), "* ok");
        assert_eq!(s.unavailable(), "- not found");
        assert_eq!(s.success("done"), "done");
        assert_eq!(s.check(), "x");
        assert_eq!(s.cross(), "!");
    }

    #[test]
    fn color_emits_ansi_and_unicode_glyphs() {
        let s = colored();
        assert!(s.error("error:").contains(ESC));
        assert!(s.summary_updates("3 updates available").contains(ESC));
        assert!(s.updates_count("  3", 3).contains(ESC));
        let avail = s.available();
        assert!(avail.contains(ESC));
        assert!(avail.contains('●'));
        assert!(s.success("done").contains(ESC));
        assert_eq!(s.check(), "✓");
        assert_eq!(s.cross(), "✗");
    }

    #[test]
    fn zero_updates_are_dim_not_accented() {
        assert_eq!(plain().updates_count("  0", 0), "  0");
        assert!(colored().updates_count("  0", 0).contains(ESC));
    }

    #[test]
    fn plain_means_ascii_glyphs() {
        assert!(plain().plain());
        assert!(!colored().plain());
        assert!(!Styles::resolve(false, ColorTheme::Dark, false).plain());
    }

    #[test]
    fn piping_drops_color_but_keeps_unicode_glyphs() {
        let s = Styles::resolve(false, ColorTheme::Dark, false);
        assert_eq!(s.error("error:"), "error:");
        assert!(!s.available().contains(ESC));
        assert_eq!(s.available(), "● ok");
        assert_eq!(s.bullet(), "·");
    }

    #[test]
    fn forced_plain_switches_to_ascii_glyphs() {
        for s in [
            Styles::resolve(true, ColorTheme::Dark, true),
            Styles::resolve(false, ColorTheme::None, true),
        ] {
            assert_eq!(s.available(), "* ok");
            assert_eq!(s.bullet(), "-");
            assert!(!s.error("error:").contains(ESC));
        }
    }
}
