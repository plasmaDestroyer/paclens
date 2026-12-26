//! Pac-Man, the progress bar every source shares. He stands where the work
//! really is: he chews as it moves and shuts his mouth while it waits. No
//! colours here, only what each piece is, so the shell and the dashboard
//! paint him in their own.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouth {
    Chew,
    /// Nothing is arriving.
    Wait,
    Done,
}

/// What a piece of the bar is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Eaten track and the pellets ahead.
    Track,
    Pac,
    Full,
}

/// The bar, `width` columns. `fancy`: colour and Unicode; without, pacman's
/// own candy bar in brackets. Pellets every third cell, as pacman spaces
/// them, and a power pellet on the last.
pub fn bar(pct: u8, width: usize, mouth: Mouth, fancy: bool) -> Vec<(Part, String)> {
    let pct = usize::from(pct.min(100));
    if !fancy {
        return candy(pct, width);
    }
    let last = width.saturating_sub(1);
    if mouth == Mouth::Done || pct == 100 {
        return vec![(Part::Full, format!("{}✓", "━".repeat(last)))];
    }
    // Half cells: open and shut on alternate steps, so he chews only as the
    // figure moves.
    let halves = pct * width * 2 / 100;
    let at = (halves / 2).min(last);
    let head = match mouth {
        Mouth::Wait => (Part::Track, "●"),
        _ if halves % 4 == 3 => (Part::Pac, "●"),
        _ => (Part::Pac, "ᗧ"),
    };
    let ahead: String = (at + 1..width)
        .map(|j| match j {
            _ if j == last => '•',
            // Never a pellet right at the mouth.
            _ if j > at + 1 && (last - j).is_multiple_of(3) => '·',
            _ => ' ',
        })
        .collect();
    vec![
        (Part::Track, "─".repeat(at)),
        (head.0, head.1.into()),
        (Part::Track, ahead),
    ]
}

/// pacman's `ILoveCandy` bar (`callback.c`, `fill_progress`): the mouth
/// follows the percent.
fn candy(pct: usize, width: usize) -> Vec<(Part, String)> {
    let cells = width.saturating_sub(2);
    let eaten = pct * cells / 100;
    let mut out = vec![(Part::Track, format!("[{}", "-".repeat(eaten)))];
    if eaten < cells {
        let head = if pct.is_multiple_of(2) { "C" } else { "c" };
        out.push((Part::Pac, head.into()));
    }
    let ahead: String = (eaten + 1..cells)
        .map(|j| match j > eaten + 1 && (cells - j).is_multiple_of(3) {
            true => 'o',
            false => ' ',
        })
        .collect();
    out.push((Part::Track, format!("{ahead}]")));
    out
}

/// What a tool other than pacman is doing, read from what it prints: what it
/// works on, at which step, how far. Nothing is guessed: no figure on the
/// screen, no percent here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Work {
    pub item: Option<String>,
    pub step: Option<&'static str>,
    pub pct: Option<u8>,
    /// `54.0M / 120M   10.2M/s`, from curl's meter.
    pub detail: Option<String>,
    pub done: Vec<String>,
    /// How many the tool said it would do.
    pub total: Option<usize>,
}

/// makepkg's headings, and what they mean here.
const STEPS: [(&str, &str); 14] = [
    ("Making package: ", "Prepare"),
    ("Checking runtime dep", "Dependencies"),
    ("Checking buildtime dep", "Dependencies"),
    ("Installing missing dep", "Dependencies"),
    ("Retrieving sources", "Download"),
    ("Validating ", "Verify"),
    ("Verifying source", "Verify"),
    ("Extracting sources", "Extract"),
    ("Starting prepare()", "Prepare"),
    ("Starting build()", "Build"),
    ("Starting check()", "Test"),
    ("Starting package", "Package"),
    ("Tidying install", "Package"),
    ("Creating package", "Package"),
];

impl Work {
    /// A line the tool finished.
    pub fn line(&mut self, line: &str) {
        let t = line.trim();
        // Something came after a full bar: that part is over, the work is not.
        if self.pct == Some(100) && !t.is_empty() {
            (self.pct, self.detail) = (None, None);
        }
        if let Some(head) = t.strip_prefix("==> ") {
            if let Some(made) = head.strip_prefix("Finished making: ") {
                self.finish(&name_version(made));
            } else if let Some(name) = head.strip_prefix("Upgrading ") {
                self.start(name, "Upgrade"); // Homebrew
            } else if let Some((from, step)) = STEPS.iter().find(|(f, _)| head.starts_with(f)) {
                let item = match *from {
                    "Making package: " => Some(name_version(&head[from.len()..])),
                    _ => self.item.take(),
                };
                self.go(item, step);
            }
        } else if let Some(n) = counted(t, &["aur ("]) {
            self.total = Some(n);
        } else if t.starts_with(":: Running ") && t.contains("-transaction hooks") {
            self.go(None, "Hooks");
        } else if let Some(name) = installing(t) {
            if self.item.as_deref() != Some(name) || self.step != Some("Install") {
                self.start(name, "Install");
            }
        } else if let Some(pct) = built(t) {
            self.pct = Some(pct);
        } else if let Some((verb, rest)) = t.split_once(' ') {
            let name = plain_name(rest);
            match verb {
                "Installing" | "Updating" | "Upgrading" if !name.is_empty() => {
                    self.start(&name, "Update");
                }
                "Installed" | "Updated" if !name.is_empty() => self.finish(&name),
                _ => {}
            }
        }
    }

    /// The line it is still writing: where progress bars live.
    pub fn live(&mut self, line: &str) {
        let t = line.trim();
        if let Some((pct, detail)) = curl(t) {
            (self.pct, self.detail) = (Some(pct), Some(detail));
        } else if let Some(pct) = percent(t).or_else(|| built(t)) {
            if let Some(name) = installing(t)
                && self.item.as_deref() != Some(name)
            {
                self.start(name, "Install");
            }
            self.pct = Some(pct);
        } else if self.pct == Some(100) && !t.is_empty() {
            // As in `line`: the full bar belongs to what is over.
            (self.pct, self.detail) = (None, None);
        }
    }

    fn start(&mut self, item: &str, step: &'static str) {
        self.go(Some(item.to_string()), step);
    }

    fn go(&mut self, item: Option<String>, step: &'static str) {
        (self.item, self.step) = (item, Some(step));
        (self.pct, self.detail) = (None, None);
    }

    fn finish(&mut self, name: &str) {
        self.go(None, "Update");
        self.step = None;
        if !self.done.iter().any(|d| d == name) {
            self.done.push(name.to_string());
        }
    }
}

/// `foo 1.2-1 (Fri Dec 25 …)` without the date.
fn name_version(t: &str) -> String {
    t.split(" (").next().unwrap_or(t).trim().to_string()
}

/// The package in `ripgrep v14.1.2`, `app/org.x.Y/x86_64/stable`, or empty
/// when the rest is a sentence (`Updating crates.io index`).
fn plain_name(rest: &str) -> String {
    let words: Vec<&str> = rest.split_whitespace().collect();
    let version = |w: &&str| {
        w.trim_start_matches('v')
            .starts_with(|c: char| c.is_ascii_digit())
    };
    let name = match words.as_slice() {
        [name] => name,
        [name, next, ..] if version(next) => name,
        _ => return String::new(),
    };
    let mut parts = name.split('/');
    match (parts.next(), parts.next()) {
        (Some("app" | "runtime"), Some(id)) => id.to_string(),
        _ => name.trim_matches('`').to_string(),
    }
}

/// `AUR (3) …` gives 3.
fn counted(t: &str, heads: &[&str]) -> Option<usize> {
    let low = t.to_ascii_lowercase();
    let rest = heads.iter().find_map(|h| low.strip_prefix(h))?;
    rest.split_once(')')?.0.parse().ok()
}

/// pacman under an AUR helper: `(1/2) upgrading foo   [###] 45%`.
fn installing(t: &str) -> Option<&str> {
    let (n, rest) = t.strip_prefix('(')?.split_once(") ")?;
    n.split_once('/')?;
    let mut words = rest.split_whitespace();
    let verb = words.next()?;
    let known = ["upgrading", "installing", "reinstalling", "downgrading"];
    let name = words.next()?.trim_end_matches("...");
    known.contains(&verb).then_some(name)
}

/// The figure right before the last `%`.
fn percent(t: &str) -> Option<u8> {
    let before = t[..t.rfind('%')?].trim_end();
    let digits = before
        .rsplit(|c: char| !c.is_ascii_digit() && c != '.')
        .next()?;
    let pct: f32 = digits.parse().ok()?;
    (0.0..=100.0).contains(&pct).then_some(pct as u8)
}

/// Build systems: `[45/120] CC x`, `[ 45%] Building`, cargo's
/// `Building [==>  ] 45/120: x`.
fn built(t: &str) -> Option<u8> {
    let of = |t: &str| {
        let (a, b) = t.split_once('/')?;
        let (a, b): (u64, u64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (b > 0 && a <= b).then(|| (a * 100 / b) as u8)
    };
    if let Some(rest) = t.strip_prefix("Building [") {
        return of(rest.split_once("] ")?.1.split(':').next()?);
    }
    let inside = t.strip_prefix('[')?.split_once(']')?.0;
    of(inside).or_else(|| inside.ends_with('%').then(|| percent(inside)).flatten())
}

/// curl's table, heading and rows: the bar already says it.
pub fn is_meter(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("% Total ") || t.starts_with("Dload ") || curl(t).is_some()
}

/// curl's meter: percent, total, percent, received, two for uploads, two
/// average speeds, up to three times (left out while unknown), speed now.
fn curl(t: &str) -> Option<(u8, String)> {
    let w: Vec<&str> = t.split_whitespace().collect();
    let times = w.get(8..w.len().checked_sub(1)?)?;
    let size = |t: &str| t.starts_with(|c: char| c.is_ascii_digit());
    if times.len() > 3 || times.iter().any(|t| !t.contains(':')) || !w.iter().all(|t| size(t)) {
        return None;
    }
    let pct = w[0].parse().ok().filter(|p| *p <= 100 && w[1] != "0")?;
    Some((pct, format!("{} / {}   {}/s", w[3], w[1], w[w.len() - 1])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn text(pct: u8, width: usize, mouth: Mouth, fancy: bool) -> String {
        let parts = bar(pct, width, mouth, fancy);
        parts.into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn he_stands_at_the_real_position() {
        assert_eq!(text(0, 12, Mouth::Chew, true), "ᗧ ·  ·  ·  •");
        assert_eq!(text(50, 12, Mouth::Chew, true), "──────ᗧ ·  •");
        assert_eq!(text(99, 12, Mouth::Chew, true), "───────────●");
        assert_eq!(text(100, 12, Mouth::Chew, true), "━━━━━━━━━━━✓");
    }

    /// The same for a line that never ends: a linker's, a long test's.
    #[test]
    fn a_full_bar_goes_when_the_live_line_moves_on() {
        let mut w = Work::default();
        w.live("################ 100%");
        w.live("");
        assert_eq!(w.pct, Some(100));
        w.live("Linking next target...");
        assert_eq!((w.pct, w.detail), (None, None));
    }

    #[test]
    fn a_finished_part_does_not_fill_the_bar_of_what_follows() {
        let mut w = Work::default();
        w.line("[100%] Built target codec");
        assert_eq!(w.pct, Some(100));
        w.line("Linking next target");
        assert_eq!(w.pct, None);
        w.line("[ 45%] Building CXX object x.o");
        w.line("a warning");
        assert_eq!(w.pct, Some(45));
    }

    #[test]
    fn he_shuts_his_mouth_while_nothing_arrives() {
        let parts = bar(50, 12, Mouth::Wait, true);
        assert_eq!(parts[1], (Part::Track, "●".to_string()));
        assert_eq!(bar(50, 12, Mouth::Chew, true)[1].0, Part::Pac);
    }

    #[test]
    fn without_colour_he_is_pacmans_own() {
        assert_eq!(text(0, 14, Mouth::Chew, false), "[C  o  o  o  ]");
        assert_eq!(text(100, 14, Mouth::Done, false), "[------------]");
    }

    #[test]
    fn the_bar_is_as_wide_as_asked() {
        for fancy in [true, false] {
            for width in 2..40 {
                for pct in 0..=100 {
                    for mouth in [Mouth::Chew, Mouth::Wait, Mouth::Done] {
                        let t = text(pct, width, mouth, fancy);
                        assert_eq!(t.width(), width, "{pct}% {t:?}");
                    }
                }
            }
        }
    }

    fn read(lines: &[&str]) -> Work {
        let mut w = Work::default();
        lines.iter().for_each(|l| w.line(l));
        w
    }

    #[test]
    fn an_aur_build_is_followed_step_by_step() {
        let mut w = read(&[
            "AUR (2)          Old Version  New Version  Make Only",
            "==> Making package: zen-browser-bin 1.13-1 (Fri 25 Dec 2026 07:00:00 PM IST)",
            "==> Checking runtime dependencies...",
            "==> Retrieving sources...",
            "  -> Downloading zen.tar.xz...",
        ]);
        assert_eq!(w.item.as_deref(), Some("zen-browser-bin 1.13-1"));
        assert_eq!((w.step, w.pct, w.total), (Some("Download"), None, Some(2)));
        w.live(" 49 57.21M  49 28.59M   0      0 28.07M      0   00:02   00:01   00:01 28.07M");
        assert_eq!(w.pct, Some(49));
        assert_eq!(w.detail.as_deref(), Some("28.59M / 57.21M   28.07M/s"));
        w.line("==> Starting build()...");
        assert_eq!((w.step, w.pct, &w.detail), (Some("Build"), None, &None));
        w.line("[30/120] CC main.o");
        assert_eq!(w.pct, Some(25));
        w.line("==> Finished making: zen-browser-bin 1.13-1 (Fri 25 Dec 2026)");
        assert_eq!(w.done, ["zen-browser-bin 1.13-1"]);
        assert_eq!((w.item, w.pct), (None, None));
    }

    /// makepkg 7 with curl 8.24, recorded: every step, and only real figures.
    #[test]
    fn a_recorded_build_reads_the_same() {
        let raw = include_bytes!("../tests/fixtures/makepkg-build.out");
        let mut screen = crate::update_view::screen::Settler::new(120);
        let (mut w, mut steps, mut figures) = (Work::default(), Vec::new(), Vec::new());
        for write in raw.split_inclusive(|b| matches!(b, b'\r' | b'\n')) {
            // As the dashboard sees it: a write ends before the return.
            let (text, end) = write.split_at(write.len() - 1);
            let mut lines = screen.feed(text);
            w.live(&screen.partial());
            lines.extend(screen.feed(end));
            lines.iter().for_each(|l| w.line(l));
            if steps.last() != w.step.as_ref() {
                steps.extend(w.step);
            }
            if figures.last() != w.pct.as_ref() {
                figures.extend(w.pct);
            }
        }
        let want = [
            "Prepare", "Download", "Verify", "Extract", "Build", "Package",
        ];
        assert_eq!(steps, want);
        assert_eq!(figures, [49, 99, 100, 33, 66, 100]);
        assert_eq!(w.done, ["demo-bin 1.13-1"]);
    }

    #[test]
    fn the_install_after_a_build_is_pacmans() {
        let mut w = Work::default();
        w.live("(1/2) upgrading zen-browser-bin    [#####-----]  45%");
        assert_eq!(w.item.as_deref(), Some("zen-browser-bin"));
        assert_eq!((w.step, w.pct), (Some("Install"), Some(45)));
        w.line(":: Running post-transaction hooks...");
        assert_eq!((w.item, w.step, w.pct), (None, Some("Hooks"), None));
    }

    #[test]
    fn other_tools_name_what_they_update() {
        let mut w = read(&[
            "    Updating crates.io index",
            "  Installing ripgrep v14.1.2",
        ]);
        assert_eq!(w.item.as_deref(), Some("ripgrep"));
        w.live("    Building [=====>       ] 45/120: regex, serde");
        assert_eq!(w.pct, Some(37));
        let w = read(&["Updating app/org.mozilla.firefox/x86_64/stable"]);
        assert_eq!(w.item.as_deref(), Some("org.mozilla.firefox"));
        let w = read(&["==> Upgrading jq", "Updated ruff v0.1.0 -> v0.2.0"]);
        assert_eq!((w.item, w.done), (None, vec!["ruff".to_string()]));
    }

    #[test]
    fn curls_table_is_known() {
        for t in [
            "  % Total    % Received % Xferd  Average Speed",
            "                                 Dload  Upload  Total",
            "100 57.21M 100 57.21M   0      0 24.93M      0   00:02   00:02         26.41M",
        ] {
            assert!(is_meter(t), "{t}");
        }
        assert!(!is_meter("==> Validating source files with sha256sums..."));
    }

    #[test]
    fn a_figure_is_only_read_where_progress_is_drawn() {
        // A sentence with a percent, a path, a date: nothing to show.
        let w = read(&[
            "100% of the tests passed",
            "[1/0] odd",
            "a/b/c",
            "(1/2) Arming x...",
        ]);
        assert_eq!(w, Work::default());
        for (t, want) in [
            ("Receiving objects:  45% (123/456), 1 MiB", Some(45)),
            ("######### 45.5%", Some(45)),
            ("8.5 MiB / 8.5 MiB (100 %)", Some(100)),
            ("[ 45%] Building C object", Some(45)),
            ("250%", None),
            ("% Total    % Received % Xferd", None),
            ("compiling", None),
        ] {
            let mut w = Work::default();
            w.live(t);
            assert_eq!(w.pct, want, "{t}");
        }
    }
}
