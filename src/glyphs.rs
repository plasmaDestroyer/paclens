//! Display glyphs of the TUI and the CLI; ASCII on the no-color path.

pub const TRACK: &str = "─";
pub const STROKE: &str = "━";
pub const HALF: &str = "╸";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs {
    pub rule: &'static str,
    pub cursor: &'static str,
    pub ellipsis: &'static str,
    pub dash: &'static str,
    pub bar: &'static str,
    pub available: &'static str,
    pub unavailable: &'static str,
    pub bullet: &'static str,
    pub up: &'static str,
    pub down: &'static str,
    pub left: &'static str,
    pub right: &'static str,
    pub pointer: &'static str,
    pub arrow: &'static str,
    pub check: &'static str,
    /// ASCII is `!`, since `x` already means checked.
    pub cross: &'static str,
    /// East-Asian Ambiguous width, like `available` in the same column: `⚠` would misalign.
    pub warning: &'static str,
    pub spinner: &'static [&'static str],
    pub tree_branch: &'static str,
    pub tree_last: &'static str,
    pub tree_pipe: &'static str,
    pub tree_blank: &'static str,
}

pub const UNICODE: Glyphs = Glyphs {
    rule: TRACK,
    cursor: "▏",
    ellipsis: "…",
    dash: "—",
    bar: "█",
    available: "●",
    unavailable: "○",
    bullet: "·",
    up: "↑",
    down: "↓",
    left: "←",
    right: "→",
    pointer: "▶ ",
    arrow: "→",
    check: "✓",
    cross: "✗",
    warning: "▲",
    spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
    tree_branch: "├─ ",
    tree_last: "└─ ",
    tree_pipe: "│  ",
    tree_blank: "   ",
};

pub const ASCII: Glyphs = Glyphs {
    rule: "-",
    cursor: "|",
    ellipsis: ".",
    dash: "-",
    bar: "#",
    available: "*",
    unavailable: "-",
    bullet: "-",
    up: "^",
    down: "v",
    left: "<",
    right: ">",
    pointer: "> ",
    arrow: "->",
    check: "x",
    cross: "!",
    warning: "!",
    spinner: &["|", "/", "-", "\\"],
    tree_branch: "|- ",
    tree_last: "`- ",
    tree_pipe: "|  ",
    tree_blank: "   ",
};

impl Glyphs {
    /// paclens prose only: never an argv preview, a filename, the child terminal or a transcript.
    pub fn prose(self, text: String) -> String {
        if self == ASCII && !text.is_ascii() {
            text.replace(['·', '—', '−'], "-")
                .replace('↑', "^")
                .replace('…', ".")
        } else {
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_and_ascii_sets_differ() {
        assert_ne!(UNICODE.available, ASCII.available);
        assert_ne!(UNICODE.unavailable, ASCII.unavailable);
        assert_ne!(UNICODE.pointer, ASCII.pointer);
        assert_ne!(UNICODE.cross, ASCII.cross);
    }

    #[test]
    fn spinner_sets_are_non_empty_and_ascii_safe() {
        assert!(!UNICODE.spinner.is_empty());
        assert!(!ASCII.spinner.is_empty());
        assert!(ASCII.spinner.iter().all(|f| f.is_ascii()));
    }

    #[test]
    fn ascii_cross_is_distinct_from_ascii_check() {
        assert_ne!(ASCII.cross, ASCII.check);
    }

    #[test]
    fn ascii_set_is_entirely_ascii() {
        for g in [
            ASCII.rule,
            ASCII.cursor,
            ASCII.ellipsis,
            ASCII.dash,
            ASCII.available,
            ASCII.unavailable,
            ASCII.bullet,
            ASCII.up,
            ASCII.down,
            ASCII.left,
            ASCII.right,
            ASCII.pointer,
            ASCII.arrow,
            ASCII.check,
            ASCII.cross,
            ASCII.tree_branch,
            ASCII.tree_last,
            ASCII.tree_pipe,
            ASCII.tree_blank,
        ] {
            assert!(g.is_ascii(), "non-ascii glyph in the ASCII set: {g:?}");
        }
    }

    #[test]
    fn horizontal_glyphs_are_one_column_in_both_sets() {
        for g in [UNICODE.left, UNICODE.right, ASCII.left, ASCII.right] {
            assert_eq!(g.chars().count(), 1, "{g:?} is not one column");
        }
    }

    #[test]
    fn glyph_values_are_what_we_expect() {
        assert_eq!(UNICODE.available, "●");
        assert_eq!(UNICODE.unavailable, "○");
        assert_eq!(ASCII.available, "*");
        assert_eq!(ASCII.unavailable, "-");
    }
}
