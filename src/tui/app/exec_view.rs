use super::*;

/// A question one key answers.
pub(super) const YES_NO: &str = "confirm manually";

pub(super) const PAGER: &str = "review or pager";

/// Quiet enough for a line that is plainly a question.
pub(super) const CLEAR_QUIET: std::time::Duration = std::time::Duration::from_millis(80);

/// The inline execution console: a vt100 screen fed by the pty's raw output
/// (exact passthrough); `done` set when the session finished.
pub struct ExecView {
    pub dashboard: Option<Dashboard>,
    pub progress: Option<(usize, usize)>,
    pub waiting: Option<&'static str>,
    pub(super) notified: bool,
    pub(super) quiet_since: std::time::Instant,
    pub(super) typed: bool,
    pub parser: vt100::Parser,
    pub done: Option<ExecutionReport>,
}

/// Lines of a run the console keeps to scroll back through.
pub(super) const SCROLLBACK: usize = 5000;

impl ExecView {
    /// Scroll the output. A full-screen pager has none to scroll: it gets
    /// arrow keys, as a terminal would send them.
    pub fn scroll(&mut self, delta: i16) -> Option<Vec<u8>> {
        let screen = self.parser.screen_mut();
        if self.done.is_none() && screen.alternate_screen() {
            let key: &[u8] = if delta < 0 { b"\x1b[A" } else { b"\x1b[B" };
            return Some(key.repeat(delta.unsigned_abs().into()));
        }
        let back = screen.scrollback();
        screen.set_scrollback(back.saturating_add_signed(-isize::from(delta)));
        None
    }

    pub fn new(rows: u16, cols: u16) -> Self {
        Self {
            dashboard: None,
            progress: None,
            waiting: None,
            notified: false,
            quiet_since: std::time::Instant::now(),
            typed: false,
            parser: vt100::Parser::new(rows.max(2), cols.max(20), SCROLLBACK),
            done: None,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let row = self.parser.screen().cursor_position().0;
        self.parser.process(bytes);
        if let Some(d) = &mut self.dashboard {
            d.follow(bytes);
        }
        if let Some(d) = &mut self.dashboard
            && d.foreground.is_none()
            && bytes.contains(&b'\n')
            && self.parser.screen().contents().contains("Sorry, try again")
        {
            d.retry = true;
        }
        self.quiet_since = std::time::Instant::now();
        if self.parser.screen().cursor_position().0 != row || bytes.contains(&b'\n') {
            self.typed = false;
            self.waiting = None;
            self.notified = false;
            if let Some(d) = &mut self.dashboard {
                d.answered();
            }
        }
    }

    /// No output for a while: Pac-Man shuts his mouth.
    pub fn stalled(&self) -> bool {
        self.quiet_since.elapsed() >= std::time::Duration::from_secs(2)
    }

    pub fn manual_input(&mut self) {
        self.typed = true;
        self.waiting = None;
        self.parser.screen_mut().set_scrollback(0);
    }

    /// sudo waits for the password now, or no longer.
    pub fn prime(&mut self, ready: bool) {
        let Some(d) = &mut self.dashboard else { return };
        d.prime = ready;
        if ready {
            // Whoever seemed to ask, look again.
            self.waiting = None;
        } else if d.asking == Some(crate::tui::dashboard::Focus::Password) {
            d.answered();
        }
    }

    /// A quiet screen suggests that input is needed: say so. With full auto
    /// on, a routine question gives back the program to answer instead; the
    /// session still checks that it is the one waiting (#27).
    pub fn check_prompt(&mut self, now: std::time::Instant, auto: bool) -> Option<&'static str> {
        if let Some(d) = &mut self.dashboard
            && self.done.is_none()
        {
            if let Some(lane) = d.foreground.and_then(|i| d.lanes.get_mut(i))
                && !lane.pacman
                && self.parser.screen().scrollback() == 0
                && let Some(line) = self
                    .parser
                    .screen()
                    .contents()
                    .lines()
                    .rev()
                    .find(|s| !s.trim().is_empty())
            {
                lane.last = line.trim().to_owned();
            }
            d.observe();
        }
        if self.done.is_some()
            || self.typed
            || self.waiting.is_some()
            || now.saturating_duration_since(self.quiet_since) < CLEAR_QUIET
        {
            return None;
        }
        // The question is on the live screen, wherever the user scrolled to:
        // full auto must never answer an old line.
        let line = self.live_line();
        let line = line.trim_end();
        // Keys typed before the panel listens are lost, so a clear question
        // gets it at once. Full auto and a plan still arriving take longer.
        let alternate = self.parser.screen().alternate_screen();
        let field = self
            .dashboard
            .as_ref()
            .and_then(|d| d.field(line, alternate));
        let clear = match full_auto::routine_asker(line) {
            Some(_) if auto => false,
            Some("pacman") => field.is_some(),
            _ => field.is_some() || line.trim_end_matches(':').ends_with(']'),
        };
        if !clear && now.saturating_duration_since(self.quiet_since) < full_auto::QUIET {
            return None;
        }
        let screen = self.parser.screen();
        if auto
            && !screen.alternate_screen()
            && let Some(asker) = full_auto::routine_asker(line)
        {
            self.typed = true; // once; the echoed answer moves the cursor on
            return Some(asker);
        }
        self.waiting = if screen.alternate_screen() || line.ends_with("(END)") || line == ":" {
            Some(PAGER)
        } else if ["[Y/n]", "[y/N]"]
            .iter()
            .any(|end| line.trim_end_matches(':').ends_with(end))
        {
            Some(YES_NO)
        } else if crate::update_view::screen_line::may_be_question(line)
            || (self.dashboard.as_ref().is_some_and(|d| d.prime) && !line.is_empty())
            || (self.dashboard.is_some()
                && (line.ends_with('>')
                    || line.ends_with("... [q]")
                    || line.contains("Password")
                    || line.contains("fingerprint")))
        {
            Some("possible prompt")
        } else {
            None
        };
        if self.waiting.is_some() {
            self.show_question();
        } else if let Some(d) = &mut self.dashboard
            && d.opened
        {
            // The pager closed and nothing else is asked.
            d.opened = false;
            d.focus = Focus::Watch;
        }
        None
    }

    /// The line the cursor is on, wherever the user scrolled to.
    pub(in crate::tui) fn live_line(&mut self) -> String {
        let screen = self.parser.screen_mut();
        let back = screen.scrollback();
        screen.set_scrollback(0);
        let row = usize::from(screen.cursor_position().0);
        let line = screen.rows(0, screen.size().1).nth(row);
        screen.set_scrollback(back);
        line.unwrap_or_default()
    }

    pub(super) fn show_question(&mut self) {
        let line = self.live_line();
        let alternate = self.parser.screen().alternate_screen();
        let pager = self.waiting == Some(PAGER);
        if let Some(d) = &mut self.dashboard {
            let field = d.field(line.trim_end(), alternate);
            d.ask(field.unwrap_or(if pager { Focus::Terminal } else { Focus::Ask }));
        }
    }

    /// The session could not tell who asked: the question is the user's.
    pub fn leave_prompt(&mut self) {
        self.waiting = Some(YES_NO);
        self.show_question();
    }

    pub fn finish(&mut self, report: ExecutionReport) {
        self.waiting = None;
        if let Some(d) = &mut self.dashboard {
            self.parser.screen_mut().set_scrollback(0);
            d.finish(&report, &self.parser.screen().contents());
        }
        self.done = Some(report);
    }

    /// Full auto stopped at a question ten seconds ago and nobody came: true
    /// once per question, for the desktop notification.
    pub fn should_notify(&mut self, now: std::time::Instant) -> bool {
        let due = self.waiting.is_some()
            && !self.notified
            && now.saturating_duration_since(self.quiet_since) >= full_auto::NOBODY_CAME;
        self.notified |= due;
        due
    }
}
