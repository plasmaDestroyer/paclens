//! Application state for the multi-screen TUI.
//!
//! `App` owns everything the screens draw: the `ScanResult`, the
//! resolved `Theme`, which `Screen` is active, the dashboard cursor + update
//! toggles, and a transient flash message. Rendering borrows `&App` and never
//! mutates; the event loop is the only mutator.

use std::collections::HashMap;

use super::dashboard::{Dashboard, Focus};
use super::input::AutoKey;
use crate::analyzer::{self, DepGraph, WhyReport};
use crate::config::{Config, ExtraMapping, MinConfidence};
use crate::executor::{ExecutionReport, full_auto};
use crate::fuzzy;
use crate::model::{ActionPlan, Package, PendingUpdate, ScanResult, Source, SourceId, summarize};
use crate::model::{Direction, MigrationReport, OverlapCandidate};
use crate::planner;
use crate::tui::theme::Theme;

/// Startup knobs the `App` keeps for the whole session.
pub struct AppOptions {
    /// [`Config::file_args`], for the paclens a run starts.
    pub config_args: Vec<String>,
    pub after_update: bool,
    pub hold_console: bool,
    /// `config.why.max_depth`.
    pub why_depth: u32,
    pub update: crate::config::schema::Update,
    /// The privilege tool detected at startup (design §11), if any.
    pub privilege_tool: Option<&'static str>,
    /// `config.overlap.ignore`, for the dashboard's overlap count.
    pub overlap_ignore: Vec<String>,
    /// `config.overlap.extra_mappings`, same.
    pub extra_mappings: Vec<ExtraMapping>,
    /// `config.overlap.min_confidence` — the overlap screen shows only
    /// candidates clearing this floor (same rule as the CLI report, P5).
    pub min_confidence: MinConfidence,
    /// `config.cleanup.orphan_ignore` — names kept out of the orphan list.
    pub orphan_ignore: Vec<String>,
    /// `config.cleanup.diff_prog` — the program the `.pacnew` review command
    /// names. Empty defers to `$DIFFPROG`, then `vimdiff`.
    pub diff_prog: String,
}

impl AppOptions {
    pub fn from_config(config: &Config, privilege_tool: Option<&'static str>) -> Self {
        AppOptions {
            config_args: config.file_args(),
            after_update: config.cleanup.after_update,
            hold_console: config.update.hold_console,
            update: config.update.clone(),
            why_depth: config.why.max_depth,
            privilege_tool,
            overlap_ignore: config.overlap.ignore.clone(),
            extra_mappings: config.overlap.extra_mappings.clone(),
            min_confidence: config.overlap.min_confidence(),
            orphan_ignore: config.cleanup.orphan_ignore.clone(),
            diff_prog: config.cleanup.diff_prog.clone(),
        }
    }

    /// Deterministic defaults for unit tests.
    #[cfg(test)]
    pub fn test() -> Self {
        AppOptions {
            config_args: Vec::new(),
            after_update: true,
            hold_console: false,
            update: Default::default(),
            why_depth: 20,
            privilege_tool: Some("sudo"),
            overlap_ignore: Vec::new(),
            extra_mappings: Vec::new(),
            min_confidence: MinConfidence::Unknown, // tests see everything
            orphan_ignore: Vec::new(),
            // Named rather than resolved, so a test never depends on whatever
            // $DIFFPROG happens to be on the machine running it.
            diff_prog: "vimdiff".to_string(),
        }
    }
}

/// Which dashboard pane owns ↑/↓: the sources table or the updates preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashPane {
    Sources,
    Updates,
    /// What needs a look, when it does not fit.
    Attention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Dashboard,
    /// Per-source package list, entered with Enter on a dashboard row.
    Packages,
    /// Overlap candidates, entered with `o`.
    Overlaps,
    /// Cleanup summary, entered with `c`.
    Cleanup,
    Storage,
    /// pacman transaction history (#8), entered with `H`.
    History,
    /// Search and install, entered with `/`.
    Search,
}

/// Which pane of the history screen owns j/k: the transaction list, or the
/// selected transaction's packages. Same two-pane focus the dashboard uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryPane {
    Transactions,
    Packages,
}

/// Package-list sort modes; `s` cycles them in this order (user decision
/// 2026-07-11). Fuzzy filtering overrides the sort while a query is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkgSort {
    /// Packages with a pending update first, then the rest (default).
    UpdatesFirst,
    /// Grouped by install reason: explicit / dependencies / apps / runtimes.
    Reason,
    /// Plain A–Z.
    Name,
    /// Largest install size first.
    Size,
}

impl PkgSort {
    pub fn label(self) -> &'static str {
        match self {
            PkgSort::UpdatesFirst => "updates",
            PkgSort::Reason => "reason",
            PkgSort::Name => "name",
            PkgSort::Size => "size",
        }
    }
    fn next(self) -> Self {
        match self {
            PkgSort::UpdatesFirst => PkgSort::Reason,
            PkgSort::Reason => PkgSort::Name,
            PkgSort::Name => PkgSort::Size,
            PkgSort::Size => PkgSort::UpdatesFirst,
        }
    }
}

/// One renderable package-list row: a dim section header (group label +
/// count, never selectable) or a package.
pub enum PkgRow<'a> {
    Header(&'static str, usize),
    Pkg(&'a Package),
}

/// Which key map is active. The exec console and log viewer are overlays
/// that outrank the screen (they can cover the dashboard). The package
/// list also has filter input and an expanded why pager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Themes,
    AutoSettings,
    Dashboard,
    AutoWarning,
    Packages,
    Why,
    PackageFilter,
    Overlaps,
    Cleanup,
    History,
    Search,
    /// The search field: letters are typed.
    SearchField,
    /// Inline log viewer overlay.
    LogView,
    /// The AI prompt for a failed run.
    Prompt,
    /// Inline execution console: keys pass through to the running command.
    Exec,
    Live(Focus),
    /// The `?` key reference: any key closes it.
    Help,
    /// The services to restart.
    Restart,
}

/// The services that can be restarted, and which are picked: none at first,
/// since a stale one can be the app this runs beside.
pub struct RestartView {
    pub units: Vec<crate::analyzer::StaleUnit>,
    /// Stale, but paclens runs inside them.
    pub kept: Vec<String>,
    /// One per unit, then one for the system's own when root can be asked.
    pub picked: Vec<bool>,
    pub cursor: usize,
}

impl RestartView {
    pub fn new(units: Vec<crate::analyzer::StaleUnit>, kept: Vec<String>, system: bool) -> Self {
        Self {
            picked: vec![false; units.len() + usize::from(system)],
            units,
            kept,
            cursor: 0,
        }
    }
    pub fn move_by(&mut self, delta: i16) {
        let last = self.picked.len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(delta.into()).min(last);
    }
    pub fn toggle(&mut self) {
        if let Some(on) = self.picked.get_mut(self.cursor) {
            *on = !*on;
        }
    }
    pub fn toggle_all(&mut self) {
        let on = !self.picked.iter().all(|on| *on);
        self.picked.fill(on);
    }
    pub fn plan(&self) -> ActionPlan {
        let picked = self.units.iter().zip(&self.picked).filter(|(_, on)| **on);
        let units: Vec<_> = picked.map(|(u, _)| u.clone()).collect();
        let system = self.picked.get(self.units.len()) == Some(&true);
        crate::planner::plan_restart(&units, system)
    }
}

/// A failed run as a prompt for an AI chat (#84): what `y` copies, the first
/// row shown, and whether it was copied.
pub struct PromptView {
    pub text: String,
    pub top: u16,
    pub copied: bool,
}

/// The inline log viewer: file contents + lines scrolled up from the end.
pub struct LogView {
    pub lines: Vec<String>,
    pub scroll: usize,
}

/// A question one key answers.
const YES_NO: &str = "confirm manually";
const PAGER: &str = "review or pager";
/// Quiet enough for a line that is plainly a question.
const CLEAR_QUIET: std::time::Duration = std::time::Duration::from_millis(80);

/// The inline execution console: a vt100 screen fed by the pty's raw output
/// (exact passthrough); `done` set when the session finished.
pub struct ExecView {
    pub dashboard: Option<Dashboard>,
    pub progress: Option<(usize, usize)>,
    pub waiting: Option<&'static str>,
    notified: bool,
    quiet_since: std::time::Instant,
    typed: bool,
    pub parser: vt100::Parser,
    pub done: Option<ExecutionReport>,
}

/// Lines of a run the console keeps to scroll back through.
const SCROLLBACK: usize = 5000;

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
        } else if d.asking == Some(super::dashboard::Focus::Password) {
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
    pub(super) fn live_line(&mut self) -> String {
        let screen = self.parser.screen_mut();
        let back = screen.scrollback();
        screen.set_scrollback(0);
        let row = usize::from(screen.cursor_position().0);
        let line = screen.rows(0, screen.size().1).nth(row);
        screen.set_scrollback(back);
        line.unwrap_or_default()
    }

    fn show_question(&mut self) {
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

/// One source's row in the dashboard table — a view-model derived from the scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRow {
    pub id: String,
    /// `None` while nothing is known — not the same as zero, and the table
    /// must not render it as one (design §3).
    pub installed: Option<usize>,
    pub updates: Option<usize>,
    /// These counts are the *previous* scan's, carried while this source's
    /// lane is still out. Real numbers, possibly stale — rendered as
    /// approximate so they cannot be read as this run's answer.
    pub stale: bool,
    /// The update count was read against a cached index: a floor, drawn
    /// `N+` (#17).
    pub floor: bool,
    pub available: bool,
    /// Included in the update plan (Space toggles; None = nothing to update).
    pub enabled: Option<bool>,
}

pub struct StorageRow {
    pub label: String,
    pub bytes: Option<u64>,
    pub detail: String,
}

pub struct App {
    pub(super) storage: Vec<StorageRow>,
    pub(super) storage_cursor: usize,
    pub(super) storage_detail: bool,
    scan: ScanResult,
    /// Rebuilt with every scan (never serialized) — powers the why pane.
    graph: DepGraph,
    /// The pacman log, parsed on first use and kept for the session (#8).
    /// The why pane follows the cursor, and re-reading megabytes of log on
    /// every keystroke would be felt; the log only grows at the tail, so a
    /// session-lifetime parse is as current as anything else on screen.
    history: std::cell::OnceCell<Vec<crate::analyzer::history::Transaction>>,
    /// Session options captured at startup.
    pub(super) opts: AppOptions,
    pub theme: Theme,
    pub picker: Option<super::theme::Picker>,
    screen: Screen,
    dash_selected: Option<usize>,
    /// Dashboard: per-source update toggle (true = included in the plan).
    enabled: HashMap<SourceId, bool>,
    /// Transient status line, cleared on the next key.
    flash: Option<String>,
    /// pacman's lock, probed live by the event loop — never from the scan,
    /// which can be an hour older than the lock (#5).
    db_lock: crate::analyzer::dblock::DbLock,
    /// A background scan is running; the dashboard shows it instead of the
    /// scan age.
    scanning: bool,
    /// Sources whose visible numbers came from the previous scan because
    /// their lane has not reported yet.
    carried: std::collections::HashSet<SourceId>,
    /// When the running scan started — the clock the `count` placeholder
    /// animates against.
    scan_started: Option<std::time::Instant>,
    /// What each source still out is doing.
    phases: std::collections::HashMap<SourceId, (crate::scanner::Phase, std::time::Instant)>,
    /// The plan one key press showed and a second runs (#35, #42, #48).
    pub armed: Option<ActionPlan>,
    pub review_key: &'static str,
    /// How long each check took last time, in ms (#62).
    usual: std::collections::BTreeMap<String, u64>,
    /// Package list: which source's packages are shown.
    pkg_source: Option<SourceId>,
    /// Package list: cursor over `visible_packages()`.
    pkg_cursor: usize,
    pub(super) why_scroll: Option<u16>,
    pub(super) preview_scroll: Option<u16>,
    pub(super) migration_scroll: u16,
    /// Package list: the fuzzy filter query.
    pkg_filter: String,
    /// Package list: the filter input line has focus.
    filter_active: bool,
    /// Columns added to (or taken from) the package screen's pane by `[`/`]`.
    pane_bias: i16,
    /// Package list: active sort mode (persists across list opens).
    pkg_sort: PkgSort,
    /// Spinner animation frame, advanced by the loop's poll tick.
    spinner_frame: usize,
    /// When this session started — the spinner's clock.
    started: std::time::Instant,
    /// Inline log viewer overlay (any screen).
    log_view: Option<LogView>,
    pub(super) prompt: Option<PromptView>,
    pub(super) restart: Option<RestartView>,
    /// Kept when the screen is left, so `/` comes back to it.
    pub(super) search: Option<super::search::SearchView>,
    /// The `?` key reference is open (any screen).
    help: bool,
    /// Full auto (#27): routine prompts are answered. `auto_ask` is its
    /// warning, open until the user takes or leaves it.
    auto: bool,
    auto_ask: bool,
    /// The auto settings are open (`a`).
    auto_open: bool,
    /// The console is running behind the dashboard (Esc).
    exec_hidden: bool,
    /// The last update's outcome line, and whether it failed (#21).
    last_run: Option<(String, bool)>,
    /// The sources whose step failed (not ignored) in the last run; the run
    /// left only them on (#22).
    retry: Vec<SourceId>,
    /// Inline execution console overlay (any screen).
    exec: Option<ExecView>,
    /// Dashboard: which pane has focus (←/→ or h/l switches).
    dash_focus: DashPane,
    /// Dashboard: scroll offset of the pending-updates pane.
    updates_scroll: usize,
    /// Dashboard: first visible row of the attention pane. The loop clamps
    /// it, since only the layout knows how many rows fit.
    pub(super) attention_scroll: usize,
    /// Package list: first visible row (scrolloff keeps the cursor away from
    /// the viewport edges).
    pkg_offset: usize,
    /// Package list: table body rows currently on screen (set by the event
    /// loop from the terminal size — the render side never mutates).
    pkg_viewport: usize,
    /// Orphan candidates in the current scan (dashboard count + cleanup
    /// screen list). Names only; sizes come off the packages.
    orphans: Vec<String>,
    /// The orphans that were only needed to build AUR packages, and which
    /// (#34). They come last in `orphans`.
    build_only: std::collections::BTreeMap<String, Vec<String>>,
    /// Cleanup screen: cursor over `orphans`.
    cleanup_cursor: usize,
    pub(super) finding: usize,
    pub(super) review_later: bool,
    review_pending: bool,
    /// The finished update left services to restart: its console offers `S`.
    pub restart_ready: bool,
    pub(super) aur_notice: Option<String>,
    pub(super) aur_holds: std::collections::BTreeSet<String>,
    moved_on: bool,
    /// History screen: cursor over the runs (see `analyzer::history::runs`).
    history_cursor: usize,
    /// History screen: which pane j/k moves.
    history_focus: HistoryPane,
    /// History screen: first visible row of the package pane. A single
    /// upgrade can touch hundreds of packages, so the pane scrolls; the
    /// transaction list is short enough not to need it yet.
    history_scroll: usize,
    /// Cleanup screen: the why side pane is open for the selected orphan.
    cleanup_why: bool,
    /// Detected overlaps, recomputed per scan (never cached — design §7).
    overlaps: Vec<OverlapCandidate>,
    /// Overlap screen: cursor over `overlaps`.
    overlap_cursor: usize,
    /// Overlap screen: Enter swaps the tradeoff pane for the migration
    /// advisory report.
    overlap_migrate: bool,
    /// `d` direction override; `None` = the report's default (toward the
    /// likely-primary side). Cleared when the cursor moves.
    migrate_direction: Option<Direction>,
    /// What the running (or just-finished) console session is doing —
    /// decides where dismissal lands.
    exec_kind: ExecKind,
    /// Staged at migration start; armed (offered on `R`) only after the copy
    /// run succeeds and the user has been told to verify.
    staged_removal: Option<StagedRemoval>,
    removal_armed: bool,
}

/// The follow-up removal a successful migration stages.
pub struct StagedRemoval {
    pub plan: ActionPlan,
    /// Backup dir, for the "kept at" flash.
    pub backup: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecKind {
    #[default]
    Update,
    Migrate,
    Removal,
    /// One AUR package rebuilt from the package list (#35).
    Rebuild,
    /// One package removed from its why report (#48).
    Remove,
    /// One cache cleaned from the cleanup screen (#42).
    Clean,
    /// Services restarted from the dashboard.
    Restart,
    /// Packages picked on the search screen.
    Install,
}

impl ExecKind {
    /// What the console calls it, running and as a noun.
    pub fn words(self) -> (&'static str, &'static str) {
        match self {
            ExecKind::Rebuild => ("rebuilding", "rebuild"),
            ExecKind::Remove => ("removing", "removal"),
            ExecKind::Clean => ("cleaning", "cache clean"),
            ExecKind::Restart => ("restarting services", "restart"),
            ExecKind::Install => ("installing", "install"),
            ExecKind::Update | ExecKind::Migrate | ExecKind::Removal => ("updating", "update"),
        }
    }
}

/// Which field a filter query hit. Ordered best-first: the derived `Ord` is
/// the ranking, so a name match sorts above a description match whatever the
/// two scored (#58).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchField {
    Name,
    Version,
    Source,
    Description,
}

impl MatchField {
    pub fn label(self) -> &'static str {
        match self {
            MatchField::Name => "name",
            MatchField::Version => "version",
            MatchField::Source => "source",
            MatchField::Description => "description",
        }
    }
}

/// Match a filter query against a package, best field first.
///
/// Only the name is fuzzy. A subsequence match over a sentence hits nearly
/// everything — "abc" would match any description carrying an a, a b and a c
/// in that order — so the other fields want the query to actually appear in
/// them.
pub fn pkg_match(query: &str, p: &Package) -> Option<(MatchField, fuzzy::Score)> {
    if let Some(score) = fuzzy::matches(query, &p.name) {
        return Some((MatchField::Name, score));
    }
    let needle = query.to_lowercase();
    let len = needle.chars().count();
    let contains = |hay: &str, min: usize| len >= min && hay.to_lowercase().contains(&needle);
    // Minimum lengths, because these fields are shared: every pacman package
    // has "pacman" in its source and a "1" somewhere in its version, so a
    // one-letter query would match the whole list rather than narrow it.
    if contains(&p.version, 2) {
        return Some((MatchField::Version, 0));
    }
    if contains(p.source_id.as_str(), 3) {
        return Some((MatchField::Source, 0));
    }
    match &p.description {
        // Longer descriptions carry more noise, so the shorter one wins a tie
        // — the same instinct fuzzy scoring already follows for names.
        Some(d) if contains(d, 3) => Some((MatchField::Description, -(d.len() as fuzzy::Score))),
        _ => None,
    }
}

/// The tail of the pacman log, parsed. A log that cannot be read yields no
/// history rather than an error: `why` is advisory, and the pane simply omits
/// the line.
#[cfg(not(test))]
fn load_history() -> Vec<crate::analyzer::history::Transaction> {
    crate::cli::history::read_tail(
        std::path::Path::new(crate::cli::history::PACMAN_LOG),
        crate::cli::history::TAIL_BYTES,
    )
    .map(|text| analyzer::history::parse(&text))
    .unwrap_or_default()
}

/// Tests never read `/var/log`: an unseeded cache stays empty, and a test that
/// wants history calls `set_history`.
#[cfg(test)]
fn load_history() -> Vec<crate::analyzer::history::Transaction> {
    Vec::new()
}

impl App {
    pub fn new(scan: ScanResult, theme: Theme, opts: AppOptions) -> Self {
        let dash_selected = scan.visible_sources().next().map(|_| 0);
        let enabled = default_toggles(&scan);
        let auto = opts.update.auto_answer;
        let graph = DepGraph::build(&scan);
        let (orphans, build_only) = orphans_of(&graph, &scan, &opts.orphan_ignore);
        let overlaps = derive_overlaps(&scan, &opts);
        let usual = scan.check_ms.clone();
        App {
            scan,
            graph,
            history: std::cell::OnceCell::new(),
            opts,
            theme,
            picker: None,
            screen: Screen::Dashboard,
            dash_selected,
            enabled,
            flash: None,
            db_lock: crate::analyzer::dblock::DbLock::Free,
            scanning: false,
            carried: std::collections::HashSet::new(),
            scan_started: None,
            phases: Default::default(),
            usual,
            armed: None,
            review_key: "u",
            build_only,
            pkg_source: None,
            pkg_cursor: 0,
            why_scroll: None,
            preview_scroll: None,
            migration_scroll: 0,
            pkg_filter: String::new(),
            filter_active: false,
            pane_bias: 0,
            pkg_sort: PkgSort::Size,
            spinner_frame: 0,
            started: std::time::Instant::now(),
            log_view: None,
            prompt: None,
            restart: None,
            search: None,
            help: false,
            auto,
            auto_ask: false,
            auto_open: false,
            exec_hidden: false,
            last_run: None,
            retry: Vec::new(),
            exec: None,
            dash_focus: DashPane::Sources,
            updates_scroll: 0,
            attention_scroll: 0,
            pkg_offset: 0,
            pkg_viewport: 0,
            orphans,
            storage: vec![],
            storage_cursor: 0,
            storage_detail: false,
            cleanup_cursor: 0,
            finding: 0,
            review_later: false,
            review_pending: false,
            restart_ready: false,
            aur_notice: None,
            aur_holds: Default::default(),
            moved_on: false,
            history_cursor: 0,
            history_focus: HistoryPane::Transactions,
            history_scroll: 0,
            cleanup_why: false,
            overlaps,
            overlap_cursor: 0,
            overlap_migrate: false,
            migrate_direction: None,
            exec_kind: ExecKind::Update,
            staged_removal: None,
            removal_armed: false,
        }
    }

    /// Swap in a fresh scan (after a refresh), keeping cursors valid.
    /// Land a partial scan — the same swap, with the scan still running.
    ///
    /// Which rows are real is not a property of the scan as a whole: each
    /// source's lane finishes when its own commands do (`checkupdates` at
    /// ~1.1s here, `flatpak remote-ls` at ~1.3s, `paru -Qua` at ~1.6s), and a
    /// source carries `last_scanned` once its numbers are in.
    pub fn replace_scan_partial(&mut self, mut scan: ScanResult) {
        // A lane that has not reported has not deleted anything either. With
        // the `last` placeholder, carry the previous scan's packages for it so
        // the row keeps showing what was true last time — a real measurement,
        // marked as an old one.
        let mut carried = std::collections::HashSet::new();
        {
            let pending: Vec<SourceId> = scan
                .sources
                .iter()
                .filter(|s| s.last_scanned.is_none())
                .map(|s| s.id.clone())
                .collect();
            // Half of a source's answer (the AUR's updates before its
            // packages) is not shown, and must not pile up in what is carried.
            scan.packages.retain(|p| !pending.contains(&p.source_id));
            scan.updates.retain(|u| !pending.contains(&u.source_id));
            for id in pending {
                let previous: Vec<Package> = self
                    .scan
                    .packages
                    .iter()
                    .filter(|p| p.source_id == id)
                    .cloned()
                    .collect();
                let previous_updates: Vec<PendingUpdate> = self
                    .scan
                    .updates
                    .iter()
                    .filter(|u| u.source_id == id)
                    .cloned()
                    .collect();
                // A cold start has nothing to carry, and an empty cell is the
                // honest answer there.
                if previous.is_empty() && previous_updates.is_empty() {
                    continue;
                }
                scan.packages.extend(previous);
                scan.updates.extend(previous_updates);
                carried.insert(id);
            }
        }
        let started = self.scan_started;
        let previous_kernel = self.scan.kernel.clone();
        let previous_pacfiles = std::mem::take(&mut self.scan.pacfiles);
        let previous_stale = std::mem::take(&mut self.scan.stale_processes);
        self.apply_scan(scan);
        // The attention findings land with the finished scan, not partway.
        // Carrying the previous run's keeps them from blinking out of the
        // system pane and back during a refresh.
        if self.scan.kernel.is_none() {
            self.scan.kernel = previous_kernel;
        }
        if self.scan.pacfiles.is_empty() {
            self.scan.pacfiles = previous_pacfiles;
        }
        if self.scan.stale_processes.is_empty() {
            self.scan.stale_processes = previous_stale;
        }
        self.carried = carried;
        self.scanning = true;
        // The clock belongs to the scan, not to each partial result that
        // lands during it.
        self.scan_started = started.or_else(|| Some(std::time::Instant::now()));
    }

    /// Move the session clock, so a spinner test need not sleep.
    #[cfg(test)]
    pub fn set_started(&mut self, at: std::time::Instant) {
        self.started = at;
    }
    /// Are this source's numbers real yet? Everything is, once no scan is
    /// running — that is the settled case every other screen assumes.
    pub fn source_counted(&self, id: &SourceId) -> bool {
        // A source still carrying the previous scan's numbers has not
        // reported, whether the scan is still running or gave up.
        if self.carried.contains(id) {
            return false;
        }
        !self.scanning
            || self
                .scan
                .sources
                .iter()
                .any(|s| &s.id == id && s.last_scanned.is_some())
    }

    /// Every source has reported. Toggling, planning, overlaps and cleanup
    /// all need this: they read across sources, so half an answer is a wrong
    /// one rather than a partial one.
    pub fn scan_settled(&self) -> bool {
        !self.scanning
    }

    pub fn replace_scan(&mut self, scan: ScanResult) {
        self.aur_holds.retain(|name| {
            if Self::can_hold(&scan, name) {
                return true;
            }
            // Missing from a failed inventory is not the same as removed. A
            // failed `-Qo` marks the source too, but sets no scan error.
            let unread = scan.sources.iter().any(|s| {
                (s.id == SourceId::pacman() || s.id == SourceId::aur())
                    && s.scan_error.is_some()
                    && scan.overlap_failures.contains(&s.id)
            });
            let still = scan.packages.iter().find(|p| {
                p.name == *name
                    && (p.source_id == SourceId::pacman() || p.source_id == SourceId::aur())
            });
            // Only a version read from a repo proves that pacman can take it
            // over. Holding it there would be a partial upgrade (design §3).
            let repo = still
                .filter(|p| !unread && p.source_id == SourceId::pacman())
                .and_then(|p| p.repo_version.as_ref());
            if let Some((repo, _)) = repo {
                self.aur_notice = Some(format!(
                    "AUR off - now in {repo}, pacman manages it: {name}"
                ));
            } else if unread || still.is_some() {
                self.aur_notice = Some(format!("AUR off - hold no longer verified: {name}"));
            }
            false
        });
        self.usual.extend(scan.check_ms.clone());
        self.apply_scan(scan);
    }

    fn apply_scan(&mut self, scan: ScanResult) {
        self.why_scroll = None;
        self.history.take();
        self.graph = DepGraph::build(&scan);
        (self.orphans, self.build_only) = orphans_of(&self.graph, &scan, &self.opts.orphan_ignore);
        self.cleanup_cursor = self
            .cleanup_cursor
            .min(self.orphans.len().saturating_sub(1));
        self.overlaps = derive_overlaps(&scan, &self.opts);
        let previous = self.dash_source().map(|s| s.id.clone());
        self.scan = scan;
        self.overlap_cursor = self
            .overlap_cursor
            .min(self.overlap_count().saturating_sub(1));
        if self.screen == Screen::Storage {
            self.open_storage();
        }
        let kept = previous
            .as_ref()
            .and_then(|id| self.scan.visible_sources().position(|s| &s.id == id));
        self.dash_selected = kept.or_else(|| {
            self.scan
                .visible_sources()
                .count()
                .checked_sub(1)
                .map(|last| self.dash_selected.unwrap_or_default().min(last))
        });
        if kept.is_some() {
            self.updates_scroll = self
                .updates_scroll
                .min(self.updates_pane_rows().saturating_sub(1));
        } else {
            self.updates_scroll = 0;
            self.attention_scroll = 0;
        }
        // A toggle outlives a rescan: a partial result lands after each lane,
        // and space works mid-scan, so a reset here undid it (#22).
        let old = std::mem::take(&mut self.enabled);
        self.enabled = default_toggles(&self.scan)
            .into_iter()
            .map(|(id, on)| {
                let on = old.get(&id).copied().unwrap_or(on)
                    && !(id == SourceId::aur() && self.aur_notice.is_some());
                (id, on)
            })
            .collect();
        self.scanning = false;
        self.carried.clear();
        self.scan_started = None;
        self.clamp_pkg_cursor();
    }

    // --- shared ---
    pub fn scan(&self) -> &ScanResult {
        &self.scan
    }
    pub fn screen(&self) -> Screen {
        self.screen
    }
    /// The active key map: overlays first, then the screen.
    pub fn input_mode(&self) -> InputMode {
        if self.picker.is_some() {
            return InputMode::Themes;
        }
        self.underlying_mode()
    }

    pub fn underlying_mode(&self) -> InputMode {
        // Overlays outrank the screen: the console and the log viewer can
        // cover any screen (the dashboard owns the update flow now).
        if self.prompt.is_some() {
            return InputMode::Prompt;
        }
        if let Some(view) = self.exec.as_ref().filter(|_| !self.exec_hidden) {
            if let Some(d) = &view.dashboard {
                return InputMode::Live(d.focus);
            }
            return InputMode::Exec;
        }
        if self.log_view.is_some() {
            return InputMode::LogView;
        }
        if self.restart.is_some() {
            return InputMode::Restart;
        }
        if self.help {
            return InputMode::Help;
        }
        if self.auto_ask {
            return InputMode::AutoWarning;
        }
        if self.auto_open {
            return InputMode::AutoSettings;
        }
        match self.screen {
            Screen::Dashboard => InputMode::Dashboard,
            Screen::Packages if self.why_scroll.is_some() => InputMode::Why,
            Screen::Packages if self.filter_active => InputMode::PackageFilter,
            Screen::Packages => InputMode::Packages,
            Screen::Overlaps => InputMode::Overlaps,
            Screen::Storage | Screen::Cleanup => InputMode::Cleanup,
            Screen::History => InputMode::History,
            Screen::Search if self.search.as_ref().is_some_and(|v| v.typing) => {
                InputMode::SearchField
            }
            Screen::Search => InputMode::Search,
        }
    }
    pub fn total_updates(&self) -> usize {
        self.scan.updates.len()
    }
    pub fn flash(&self) -> Option<&str> {
        self.flash.as_deref()
    }
    pub fn set_flash(&mut self, msg: impl Into<String>) {
        self.flash = Some(msg.into());
    }
    pub fn clear_flash(&mut self) {
        self.flash = None;
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning
    }
    /// The scan died. Sources that never reported keep the previous scan's
    /// numbers and stay marked as such — a failed scan must not leave old
    /// counts wearing a green "ok" (design §3).
    pub fn fail_scan(&mut self) {
        // A partial scan cannot authorize --ignore. Avoid silently running
        // the full AUR upgrade after losing the evidence for a hold.
        if !self.aur_holds.is_empty() {
            self.enabled.insert(SourceId::aur(), false);
            self.aur_notice = Some("AUR off - scan failed, holds cleared".into());
            self.aur_holds.clear();
        }
        self.review_pending = false;
        self.scanning = false;
        self.scan_started = None;
    }
    pub fn set_scanning(&mut self, scanning: bool) {
        self.scanning = scanning;
        self.phases.clear();
    }

    pub fn set_phase(&mut self, id: SourceId, phase: crate::scanner::Phase) {
        self.phases.insert(id, (phase, std::time::Instant::now()));
    }

    /// How far a source still out has come, when both numbers are real.
    pub fn phase_ratio(&self, id: &SourceId) -> Option<(usize, usize)> {
        use crate::scanner::Phase;
        match self.phases.get(id)?.0 {
            Phase::Measuring(done, all) if done < all => Some((done, all)),
            _ => None,
        }
    }

    /// Packages `pacman -Qi` listed last time; the AUR's are among them.
    fn last_read(&self) -> usize {
        let alpm = [SourceId::pacman(), SourceId::aur()];
        let packages = self.scan.packages.iter();
        packages.filter(|p| alpm.contains(&p.source_id)).count()
    }

    /// What a source still out is doing, in at most `width` columns. A number
    /// that does not fit is left out, never cut short.
    pub fn phase_label(&self, id: &SourceId, width: usize) -> String {
        use crate::scanner::Phase;
        let (phase, since) = match self.phases.get(id) {
            Some((phase, at)) => (Some(phase), at.elapsed()),
            None => (None, Default::default()),
        };
        let label = match phase {
            Some(Phase::Reading(n)) => {
                // The last scan's count is only a guide, so it goes once it
                // is passed.
                let last = self.last_read();
                if *n <= last {
                    format!("read {n}/{last}")
                } else {
                    format!("read {n}")
                }
            }
            // About how long it took last time, until it takes longer than
            // that: an estimate nobody is still inside says nothing (#62).
            Some(Phase::Checking) => match self.usual.get(id.as_str()) {
                Some(ms) if since.as_millis() < u128::from(*ms) => {
                    format!("checking ~{}s", ms.div_ceil(1000))
                }
                _ => "checking".into(),
            },
            Some(Phase::Measuring(done, all)) => format!("sizes {done}/{all}"),
            None => "scanning".into(),
        };
        if label.len() <= width {
            label
        } else {
            "scanning".into()
        }
    }

    /// Advance the spinner (called on every loop tick).
    ///
    /// The frame is a function of elapsed time rather than a count of ticks,
    /// so the loop can redraw as fast as it likes — the climbing counts want
    /// 30ms — without the spinner turning into a blur.
    pub fn tick(&mut self) {
        self.spinner_frame = self.started.elapsed().as_millis() as usize / 120;
    }
    /// The current spinner glyph from the active theme's frame set.
    pub fn spinner(&self) -> &'static str {
        let frames = self.theme.glyphs.spinner;
        frames[self.spinner_frame % frames.len()]
    }

    // --- screen navigation ---

    /// Move the active screen's cursor forward / back. On the dashboard the
    /// focused pane decides: sources cursor vs updates-pane scroll.
    pub fn on_next(&mut self) {
        match (self.screen, self.dash_focus) {
            (Screen::Dashboard, DashPane::Sources) => self.select_next(),
            (Screen::Dashboard, DashPane::Updates) => {
                let max = self.updates_pane_rows().saturating_sub(1);
                self.updates_scroll = (self.updates_scroll + 1).min(max);
            }
            (Screen::Dashboard, DashPane::Attention) => self.attention_scroll += 1,
            (Screen::Packages, _) => self.pkg_move(1),
            (Screen::Search, _) => self.search_move(1),
            (Screen::Overlaps, _) => {
                let max = self.overlap_count().saturating_sub(1);
                self.overlap_cursor = (self.overlap_cursor + 1).min(max);
                if self.selected_shadow().is_some() {
                    self.overlap_migrate = false;
                }
                self.migrate_direction = None; // per-candidate intent
                if self.removal_armed {
                    self.disarm_removal();
                }
            }
            (Screen::Storage, _) => {
                self.storage_cursor =
                    (self.storage_cursor + 1).min(self.storage.len().saturating_sub(1))
            }
            (Screen::Cleanup, _) => {
                let max = self.orphans.len().saturating_sub(1);
                self.cleanup_cursor = (self.cleanup_cursor + 1).min(max);
            }
            (Screen::History, _) => match self.history_focus {
                HistoryPane::Transactions => {
                    let max = self.history_runs().len().saturating_sub(1);
                    self.history_cursor = (self.history_cursor + 1).min(max);
                    // A new transaction is a new list; keeping row 40 of the
                    // last one would open the pane somewhere arbitrary.
                    self.history_scroll = 0;
                }
                HistoryPane::Packages => {
                    let max = self.history_detail_rows().saturating_sub(1);
                    self.history_scroll = (self.history_scroll + 1).min(max);
                }
            },
        }
    }
    pub fn on_prev(&mut self) {
        match (self.screen, self.dash_focus) {
            (Screen::Dashboard, DashPane::Sources) => self.select_prev(),
            (Screen::Dashboard, DashPane::Updates) => {
                self.updates_scroll = self.updates_scroll.saturating_sub(1);
            }
            (Screen::Dashboard, DashPane::Attention) => {
                self.attention_scroll = self.attention_scroll.saturating_sub(1);
            }
            (Screen::Packages, _) => self.pkg_move(-1),
            (Screen::Search, _) => self.search_move(-1),
            (Screen::Overlaps, _) => {
                self.overlap_cursor = self.overlap_cursor.saturating_sub(1);
                self.migrate_direction = None;
                if self.removal_armed {
                    self.disarm_removal();
                }
            }
            (Screen::Storage, _) => self.storage_cursor = self.storage_cursor.saturating_sub(1),
            (Screen::Cleanup, _) => {
                self.cleanup_cursor = self.cleanup_cursor.saturating_sub(1);
            }
            (Screen::History, _) => match self.history_focus {
                HistoryPane::Transactions => {
                    self.history_cursor = self.history_cursor.saturating_sub(1);
                    self.history_scroll = 0;
                }
                HistoryPane::Packages => {
                    self.history_scroll = self.history_scroll.saturating_sub(1);
                }
            },
        }
    }

    // --- dashboard pane focus + updates scroll ---
    pub fn dash_focus(&self) -> DashPane {
        self.dash_focus
    }
    pub fn focus_sources(&mut self) {
        self.dash_focus = DashPane::Sources;
    }
    #[cfg(test)]
    pub fn focus_updates(&mut self) {
        self.dash_focus = DashPane::Updates;
    }
    /// The wheel moves the pane under it and leaves the focus where it was.
    /// A row at a time through the sources, three through text.
    pub fn wheel(&mut self, pane: Option<DashPane>, delta: i16) {
        let focus = self.dash_focus;
        self.dash_focus = pane.unwrap_or(focus);
        let sources = self.screen == Screen::Dashboard && self.dash_focus == DashPane::Sources;
        for _ in 0..if sources { 1 } else { 3 } {
            if delta < 0 {
                self.on_prev()
            } else {
                self.on_next()
            }
        }
        self.dash_focus = focus;
    }
    pub fn focus_left(&mut self) {
        match self.screen {
            Screen::History => self.history_focus = HistoryPane::Transactions,
            Screen::Dashboard => {
                self.dash_focus = match self.dash_focus {
                    DashPane::Sources => DashPane::Attention,
                    DashPane::Attention => DashPane::Updates,
                    DashPane::Updates => DashPane::Sources,
                }
            }
            Screen::Storage => self.storage_detail = false,
            Screen::Search => self.search_source(-1),
            Screen::Packages => self.preview_scroll = None,
            Screen::Cleanup => self.cleanup_why = false,
            Screen::Overlaps if self.overlap_migrate => self.close_overlaps(),
            _ => {}
        }
    }
    pub fn focus_right(&mut self) {
        match self.screen {
            Screen::History => self.history_focus = HistoryPane::Packages,
            Screen::Dashboard => {
                self.dash_focus = match self.dash_focus {
                    DashPane::Sources => DashPane::Updates,
                    DashPane::Updates => DashPane::Attention,
                    DashPane::Attention => DashPane::Sources,
                }
            }
            Screen::Storage if !self.storage_detail => self.toggle_why(),
            Screen::Search => self.search_source(1),
            Screen::Packages if self.selected_package().is_some() => {
                self.preview_scroll.get_or_insert(0);
            }
            Screen::Cleanup if !self.cleanup_why && !self.orphans.is_empty() => self.toggle_why(),
            Screen::Overlaps if !self.overlap_migrate => self.toggle_why(),
            _ => {}
        }
    }

    pub fn updates_scroll(&self) -> usize {
        self.updates_scroll
    }

    /// Renderable rows of the pending-updates pane — the scroll clamp. The
    /// pane shows only the selected source's updates (one row each).
    fn updates_pane_rows(&self) -> usize {
        match self.dash_source() {
            Some(source) => self.updates_for(&source.id).len(),
            None => 0,
        }
    }

    // --- dashboard ---
    pub fn selected(&self) -> Option<usize> {
        self.dash_selected
    }

    pub fn rows(&self) -> Vec<SourceRow> {
        self.scan
            .visible_sources()
            .map(|s| {
                let summary = summarize(&self.scan, |id| id == &s.id);
                // A count appears when its own source reports, not when the
                // scan as a whole finishes. Until then the cells are empty:
                // "not counted yet" and "zero" are different answers and must
                // not look alike (design §3).
                let counted = self.source_counted(&s.id);
                // A source still out can keep the last scan's numbers: a
                // measurement from this morning beats an empty cell, as long
                // as the screen says which it is.
                let stale = !counted && self.carried.contains(&s.id);
                let known = (counted && !s.unchecked()) || stale;
                let failed = s.scan_error.is_some();
                let installed = (known && !failed).then_some(summary.installed);
                // A source with no update path checked nothing: it has no
                // count to show, and "0" there reads as "none pending"
                // (design §3). What it *has* installed is still known.
                let updates = (known && s.available && !failed).then_some(summary.updates);
                let enabled = (s.available && !failed && counted && !self.scan.reports_only(&s.id))
                    .then(|| self.is_enabled(&s.id));
                SourceRow {
                    id: s.id.to_string(),
                    installed,
                    updates,
                    stale,
                    floor: s.counts_floor(),
                    available: s.available,
                    enabled,
                }
            })
            .collect()
    }

    fn select_next(&mut self) {
        let len = self.scan.visible_sources().count();
        if len == 0 {
            return;
        }
        self.dash_selected = Some(match self.dash_selected {
            Some(i) if i + 1 < len => i + 1,
            Some(i) => i,
            None => 0,
        });
        // The updates pane shows the selected source — restart its scroll.
        self.updates_scroll = 0;
    }
    fn select_prev(&mut self) {
        if self.dash_selected.is_none() {
            return;
        }
        self.dash_selected = Some(match self.dash_selected {
            Some(0) | None => 0,
            Some(i) => i - 1,
        });
        self.updates_scroll = 0;
    }

    /// The source selected on the dashboard (drives the updates pane).
    pub fn dash_source(&self) -> Option<&Source> {
        self.scan.visible_sources().nth(self.dash_selected?)
    }

    // --- overlap screen ---
    pub fn open_overlaps(&mut self) {
        self.overlap_cursor = self
            .overlap_cursor
            .min(self.overlap_count().saturating_sub(1));
        self.overlap_migrate = false;
        self.migrate_direction = None;
        self.screen = Screen::Overlaps;
    }
    pub fn overlaps(&self) -> &[OverlapCandidate] {
        &self.overlaps
    }
    pub fn overlap_cursor(&self) -> usize {
        self.overlap_cursor
    }
    /// The note for whichever source the dashboard cursor is on — why it is
    /// degraded, and what fixes it. Any source can have one (#11).
    pub fn selected_source_note(&self) -> Option<String> {
        let source = self.dash_source()?;
        self.scan.source_note_compact(&source.id)
    }

    pub fn selected_overlap(&self) -> Option<&OverlapCandidate> {
        self.overlaps.get(self.overlap_cursor)
    }
    /// Esc unwinds: armed removal first (keep the source), then the
    /// migration pane, then back to the dashboard.
    pub fn close_overlaps(&mut self) {
        if self.removal_armed {
            self.disarm_removal();
        } else if self.overlap_migrate {
            self.overlap_migrate = false;
            self.migrate_direction = None;
        } else {
            self.screen = Screen::Dashboard;
        }
    }
    pub fn is_migrate_open(&self) -> bool {
        self.overlap_migrate && self.selected_overlap().is_some()
    }
    /// The migration advisory for the selected overlap — recomputed
    /// per draw off the scan (P5), honoring the `d` direction override.
    pub fn migration_report(&self) -> Option<MigrationReport> {
        let candidate = self.selected_overlap()?;
        Some(analyzer::migrate::report(
            &self.scan,
            candidate,
            &self.opts.extra_mappings,
            self.migrate_direction,
        ))
    }
    /// `d` on the open report: flip the migration direction.
    pub fn flip_migrate_direction(&mut self) {
        if !self.overlap_migrate {
            return;
        }
        if let Some(report) = self.migration_report() {
            self.migration_scroll = 0;
            self.migrate_direction = Some(report.direction.flipped());
        }
    }

    // --- cleanup screen ---
    pub fn open_storage(&mut self) {
        self.storage = self
            .scan
            .packages
            .iter()
            .zip(self.graph.sizes(&self.scan))
            .map(|(p, (bytes, inclusive))| StorageRow {
                label: match (&p.flatpak_ref, p.scope) {
                    (Some(r), Some(scope)) => format!(
                        "{} {}  {}",
                        p.installation.as_deref().unwrap_or(scope.label()),
                        r.rsplit('/').next().unwrap_or("?"),
                        p.name
                    ),
                    _ => format!("{}  {}", p.source_id.as_str(), p.name),
                },
                bytes,
                detail: format!(
                    "{} {}   Inclusive estimate: {}",
                    match (&p.flatpak_ref, p.scope) {
                        (Some(r), Some(scope)) =>
                            format!("{} {r}", p.installation.as_deref().unwrap_or(scope.label())),
                        _ => p.name.clone(),
                    },
                    p.version,
                    inclusive
                        .map(crate::format::human_bytes)
                        .unwrap_or_else(|| "unknown".into())
                ),
            })
            .collect();
        let cache = &self.scan.cache_sizes;
        if let Some(bytes) = cache.pacman_cache_bytes {
            let reclaim = cache
                .pacman_cache_reclaimable_bytes
                .map(crate::format::human_bytes)
                .unwrap_or_else(|| "unknown".into());
            self.storage.push(StorageRow {
                bytes: Some(bytes),
                label: format!("pacman cache ({reclaim} reclaimable)"),
                detail: format!(
                    "/var/cache/pacman/pkg - {reclaim} reclaimable with {}. See cleanup (c).",
                    cache.paccache
                ),
            });
        }
        if let Some(bytes) = cache.aur_cache_bytes {
            self.storage.push(StorageRow {
                bytes: Some(bytes),
                label: "AUR build cache".into(),
                detail: "Helper build directory. Total includes files the helper may keep.".into(),
            });
        }
        for (id, &bytes) in &self.scan.flatpak_profile_sizes {
            self.storage.push(StorageRow {
                bytes: Some(bytes),
                label: format!("profile  {id}"),
                detail: format!("~/.var/app/{id} - personal data, separate from installed app"),
            });
        }
        self.storage
            .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.label.cmp(&b.label)));
        self.storage_cursor = 0;
        self.storage_detail = false;
        self.screen = Screen::Storage;
    }
    pub fn back_storage(&mut self) {
        if self.storage_detail {
            self.storage_detail = false;
        } else {
            self.screen = Screen::Dashboard;
        }
    }
    // --- cleanup screen ---
    pub fn findings(&self) -> Vec<String> {
        let mut items = Vec::new();
        match self.reboot_status() {
            crate::analyzer::RebootStatus::Recommended { packages } => items.push(format!(
                "Reboot recommended: {} upgraded",
                packages.join(", ")
            )),
            status if status.is_required() => {
                items.push("Reboot required after kernel upgrade".into())
            }
            _ => {}
        }
        for unit in self.stale_units() {
            let name = crate::format::display_command(&[unit.unit]);
            items.push(format!("Review stale service (inferred): {name}"));
        }
        for f in self.pacfiles() {
            items.push(format!(
                "Review {}: {}",
                f.kind.label(),
                crate::format::display_command(&[f.base().to_owned()])
            ));
        }
        if !self.orphans.is_empty() {
            items.push(format!(
                "Review {} orphan candidates with Enter",
                self.orphans.len()
            ));
        }
        if self.unused_runtime_summary().0 > 0 {
            items.push("Review unused Flatpak runtimes".into());
        }
        if let Some(n) = self.scan.cache_sizes.pacman_cache_reclaimable_bytes
            && n > 0
        {
            items.push(format!(
                "Cache: {} reclaimable with {}",
                crate::format::human_bytes(n),
                self.scan.cache_sizes.paccache
            ));
        }
        items
    }

    pub fn next_finding(&mut self) {
        if self.screen == Screen::Cleanup {
            self.cleanup_why = false;
            self.finding = (self.finding + 1) % self.findings().len().max(1);
        }
    }

    pub fn note_activity(&mut self) {
        if self.review_pending || self.exec_hidden() {
            self.moved_on = true;
        }
    }

    pub fn review_after_scan(&mut self) {
        if !self.scan_settled() || !std::mem::take(&mut self.review_pending) {
            return;
        }
        if self.findings().is_empty() {
            return;
        }
        if self.moved_on || self.input_mode() != InputMode::Dashboard || self.exec.is_some() {
            self.review_later = true;
        } else {
            self.open_cleanup();
        }
    }

    pub fn open_cleanup(&mut self) {
        self.review_later = false;
        self.finding = 0;
        self.cleanup_cursor = self
            .cleanup_cursor
            .min(self.orphans.len().saturating_sub(1));
        self.cleanup_why = false;
        self.screen = Screen::Cleanup;
    }
    /// The AUR packages that needed `orphan` to be built, if that is all it
    /// was for.
    pub fn built(&self, orphan: &str) -> Option<&[String]> {
        self.build_only.get(orphan).map(Vec::as_slice)
    }
    pub fn cleanup_orphans(&self) -> &[String] {
        &self.orphans
    }
    pub fn cleanup_cursor(&self) -> usize {
        self.cleanup_cursor
    }
    pub fn is_cleanup_why_open(&self) -> bool {
        self.cleanup_why
    }
    pub fn selected_orphan(&self) -> Option<&str> {
        self.orphans.get(self.cleanup_cursor).map(|s| s.as_str())
    }
    /// The why report for the selected orphan (Enter opens it — the roadmap
    /// rule: read the why before any removal suggestion).
    pub fn cleanup_why_report(&self) -> Option<WhyReport> {
        let name = self.selected_orphan()?;
        Some(analyzer::why(
            &self.scan,
            &self.graph,
            name,
            self.opts.why_depth,
        ))
    }
    /// Esc unwinds: why pane first, then back to the dashboard.
    pub fn back_cleanup(&mut self) {
        if self.cleanup_why {
            self.cleanup_why = false;
        } else {
            self.screen = Screen::Dashboard;
        }
    }
    // --- history screen (#8) ---

    /// The parsed pacman log, shared with the why pane's one-liner — one
    /// parse per session serves both.
    pub fn history_transactions(&self) -> &[crate::analyzer::history::Transaction] {
        self.history.get_or_init(load_history)
    }
    pub fn open_history(&mut self) {
        self.history_cursor = self
            .history_cursor
            .min(self.history_runs().len().saturating_sub(1));
        self.history_focus = HistoryPane::Transactions;
        self.history_scroll = 0;
        self.screen = Screen::History;
    }
    /// Esc unwinds one layer: the package pane's focus first, then the screen.
    pub fn back_history(&mut self) {
        if self.history_focus == HistoryPane::Packages {
            self.history_focus = HistoryPane::Transactions;
        } else {
            self.screen = Screen::Dashboard;
        }
    }
    pub fn history_cursor(&self) -> usize {
        self.history_cursor
    }
    pub fn history_focus(&self) -> HistoryPane {
        self.history_focus
    }
    pub fn history_scroll(&self) -> usize {
        self.history_scroll
    }
    /// The transactions grouped into the runs that produced them (#8). An
    /// AUR helper writes one transaction per package it builds, so the raw
    /// list answers "what did alpm do" where the reader asked "what did I
    /// just upgrade".
    pub fn history_runs(&self) -> Vec<crate::analyzer::history::Run<'_>> {
        crate::analyzer::history::runs(self.history_transactions())
    }
    pub fn selected_run(&self) -> Option<crate::analyzer::history::Run<'_>> {
        self.history_runs().get(self.history_cursor).copied()
    }
    /// Rows the package pane would draw for the selection — a heading per
    /// group plus its events. The scroll clamp needs the count, and the
    /// renderer needs the same grouping, so both ask this.
    fn history_detail_rows(&self) -> usize {
        match self.selected_run() {
            Some(run) => {
                let events = crate::analyzer::history::run_events(run);
                crate::analyzer::history::grouped(&events)
                    .iter()
                    .map(|(_, events)| events.len() + 1)
                    .sum()
            }
            None => 0,
        }
    }

    /// Unused flatpak runtimes for the cache pane: (count, total bytes of
    /// the sized ones).
    pub fn unused_runtime_summary(&self) -> (usize, u64) {
        let unused = self.graph.unused_runtimes(&self.scan);
        let bytes = unused.iter().filter_map(|p| p.size_bytes).sum();
        (unused.len(), bytes)
    }
    /// Installed size of one orphan, if the scan knows it.
    pub fn orphan_size(&self, name: &str) -> Option<u64> {
        self.scan
            .packages
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.size_bytes)
    }

    // --- update toggles (dashboard-owned) ---
    pub fn is_enabled(&self, id: &SourceId) -> bool {
        self.enabled.get(id).copied().unwrap_or(true)
    }

    /// Pending updates for one source (the right pane), in scan order.
    pub fn updates_for(&self, id: &SourceId) -> Vec<&PendingUpdate> {
        self.scan
            .updates
            .iter()
            .filter(|u| &u.source_id == id)
            .collect()
    }

    /// The plan for the currently enabled sources — the same full upgrade
    /// `paclens update` runs (P5).
    pub fn update_plan(&self) -> ActionPlan {
        let visible: Vec<_> = self.scan.visible_sources().map(|s| &s.id).collect();
        let mut plan = planner::plan_full_upgrade(&self.scan, |id| {
            visible.contains(&id) && self.is_enabled(id)
        });
        if !self.aur_holds.is_empty()
            && self
                .aur_holds
                .iter()
                .all(|name| Self::can_hold(&self.scan, name))
            && let Some(step) = plan
                .steps
                .iter_mut()
                .find(|s| s.source_id == SourceId::aur())
        {
            step.command.extend([
                "--ignore".into(),
                self.aur_holds.iter().cloned().collect::<Vec<_>>().join(","),
            ]);
            step.targets.retain(|n| !self.aur_holds.contains(n));
        }
        let tool = self.privilege_tool();
        let plan = planner::with_hooks(plan, &self.opts.update, tool);
        if self.opts.update.restarts_itself(self.auto) {
            planner::with_restarts(plan, tool, &self.opts.config_args)
        } else {
            plan
        }
    }

    pub fn sudo_interval(&self) -> Option<std::time::Duration> {
        if self.auto() && self.review_key == "u" {
            Some(std::time::Duration::from_secs(
                self.opts.update.sudo_loop_interval.max(30),
            ))
        } else {
            self.opts.update.loop_interval()
        }
    }

    /// Quiet sources run beside pacman: the plan marks them `&`.
    pub fn parallel(&self) -> bool {
        self.opts.update.parallel
    }

    pub fn privilege_tool(&self) -> Option<&'static str> {
        self.opts.privilege_tool
    }

    pub fn orphan_count(&self) -> usize {
        self.orphans.len()
    }
    pub fn overlap_count(&self) -> usize {
        self.overlaps.len() + self.scan.shadows.len()
    }
    pub fn selected_shadow(&self) -> Option<&analyzer::shadows::Shadow> {
        self.scan
            .shadows
            .get(self.overlap_cursor.checked_sub(self.overlaps.len())?)
    }

    /// The `.pacnew` / `.pacsave` leftovers, newest first (#2).
    pub fn pacfiles(&self) -> Vec<&crate::analyzer::PacFile> {
        crate::analyzer::pacfiles::review_order(&self.scan.pacfiles)
    }

    /// The diff program the review commands name: the config knob, else
    /// `$DIFFPROG`, else `vimdiff` — `pacdiff`'s own order.
    pub fn diff_program(&self) -> String {
        crate::analyzer::pacfiles::diff_program(
            &self.opts.diff_prog,
            std::env::var("DIFFPROG").ok().as_deref(),
        )
    }

    /// Packages in no configured repository (#77) — pacman manages them,
    /// nothing can update them.
    pub fn unowned_packages(&self) -> Vec<&crate::model::Package> {
        crate::analyzer::provenance::unowned(&self.scan.packages)
    }

    /// Installed packages no configured repo can reach — they never update
    /// again, and nothing else on the dashboard would say so (#78).
    pub fn stranded_count(&self) -> usize {
        crate::analyzer::outranked::outranked(&self.scan).len()
    }

    /// Units running against files an upgrade replaced (#4). Inferred, and
    /// only what this user could see.
    /// How many of them `S` can restart, and how many are apps to reopen.
    pub fn stale_counts(&self) -> (usize, usize) {
        let units = self.stale_units();
        let services = units.iter().filter(|u| u.restart_command().is_some());
        let services = services.count();
        (services, units.len() - services)
    }

    pub fn stale_units(&self) -> Vec<crate::analyzer::StaleUnit> {
        crate::analyzer::stale_units(&self.scan.stale_processes)
    }

    /// Does the running kernel still match the installed one (#3)? Recomputed
    /// per frame from the scan — it is a comparison of two strings, not work.
    pub fn db_lock(&self) -> &crate::analyzer::dblock::DbLock {
        &self.db_lock
    }
    /// A refused `u` left the old lock's sentence in the flash; it goes with
    /// the lock it describes. Any other flash stays.
    pub fn set_db_lock(&mut self, lock: crate::analyzer::dblock::DbLock) {
        if lock != self.db_lock
            && self.flash.is_some()
            && self.flash == self.db_lock.explain(self.privilege_tool())
        {
            self.flash = None;
        }
        self.db_lock = lock;
    }
    pub fn reboot_status(&self) -> crate::analyzer::RebootStatus {
        crate::analyzer::reboot_status(self.scan.kernel.as_ref(), &self.scan.packages)
    }

    /// The pacman source scanned via the stale `-Qu` fallback, if so. Only
    /// pacman: the hint names pacman-contrib, and brew or fwupd reading a
    /// cached index is said by their own notes (#17).
    pub fn stale_update_counts(&self) -> bool {
        self.scan
            .visible_sources()
            .any(|s| s.id == SourceId::pacman() && s.available && !s.accurate_updates)
    }

    /// Space on the dashboard: toggle the selected source in/out of the
    /// update plan. Any source with an update path toggles: its tool checks
    /// for itself when the plan runs.
    pub fn toggle_selected(&mut self) {
        let Some(source) = self.dash_source() else {
            return;
        };
        let id = source.id.clone();
        if self.scan.reports_only(&id) {
            let note = self.scan.npm_note().filter(|_| id == SourceId::npm());
            self.set_flash(note.unwrap_or_else(|| format!("{id}: report-only")));
            return;
        }
        if !source.available {
            self.set_flash(format!("{id} has no update path"));
            return;
        }
        if id == SourceId::aur() {
            self.aur_notice = None;
        }
        let now = !self.is_enabled(&id);
        self.enabled.insert(id, now);
    }

    // --- console in the background ---
    /// Is a run going on behind the screens?
    pub fn ignores_failure(&self, id: &SourceId) -> bool {
        self.opts.update.ignores(id)
    }

    pub fn hold_console(&self) -> bool {
        self.opts.hold_console
    }

    pub fn exec_hidden(&self) -> bool {
        self.exec.is_some() && self.exec_hidden
    }
    pub fn hide_exec(&mut self) {
        self.exec_hidden = true;
        self.screen = Screen::Dashboard;
    }
    pub fn show_exec(&mut self) {
        self.exec_hidden = false;
    }

    // --- key reference ---
    pub fn is_help_open(&self) -> bool {
        self.help
    }
    pub fn toggle_help(&mut self) {
        self.help = !self.help;
    }

    // --- full auto (#27) ---
    pub fn auto(&self) -> bool {
        self.auto
    }
    pub fn auto_ask(&self) -> bool {
        self.auto_ask
    }
    /// The auto settings or the warning cover the screen.
    pub fn auto_open(&self) -> bool {
        self.auto_open || self.auto_ask
    }
    pub fn open_auto(&mut self) {
        self.auto_open = true;
    }
    /// One key in the auto settings. `Save` is the event loop's: it writes.
    pub fn auto_key(&mut self, key: AutoKey) {
        let update = &mut self.opts.update;
        match key {
            AutoKey::FullAuto => self.toggle_auto(),
            AutoKey::Parallel => update.parallel = !update.parallel,
            AutoKey::Restarts => {
                update.restart_services = update.restart_services().next().name().into()
            }
            AutoKey::Sudo => update.sudo_loop = !update.sudo_loop,
            AutoKey::Notify => update.notify_reboot = !update.notify_reboot,
            AutoKey::Cleanup => self.opts.after_update = !self.opts.after_update,
            AutoKey::Close => self.auto_open = false,
            AutoKey::Save => {}
        }
    }
    /// The auto settings as they are now, for the config file.
    pub fn auto_settings(&self) -> [crate::config::Setting; 6] {
        let update = &self.opts.update;
        [
            ("update", "auto_answer", self.auto.into()),
            ("update", "parallel", update.parallel.into()),
            (
                "update",
                "restart_services",
                update.restart_services().name().into(),
            ),
            ("update", "sudo_loop", update.sudo_loop.into()),
            ("update", "notify_reboot", update.notify_reboot.into()),
            ("cleanup", "after_update", self.opts.after_update.into()),
        ]
    }
    /// Off at once. On only through the warning, and not under a run that
    /// started without it.
    pub fn toggle_auto(&mut self) {
        if self.auto {
            self.auto = false;
        } else if self.exec.is_some() {
            self.set_flash("full auto can be turned on after this run");
        } else {
            self.auto_ask = true;
        }
    }
    pub fn answer_auto_warning(&mut self, yes: bool) {
        self.auto = yes;
        self.auto_ask = false;
    }

    // --- inline log viewer ---
    pub fn log_view(&self) -> Option<&LogView> {
        self.log_view.as_ref()
    }
    pub fn open_log(&mut self, text: String) {
        self.log_view = Some(LogView {
            lines: text.lines().map(|l| l.to_string()).collect(),
            scroll: 0,
        });
    }
    pub fn close_log(&mut self) {
        self.log_view = None;
    }
    pub fn log_scroll(&mut self, delta: i64) {
        if let Some(view) = &mut self.log_view {
            let max = view.lines.len().saturating_sub(1) as i64;
            view.scroll = (view.scroll as i64 - delta).clamp(0, max) as usize;
        }
    }

    // --- inline execution console ---
    pub fn exec(&self) -> Option<&ExecView> {
        self.exec.as_ref()
    }
    /// Open the console with a vt100 screen matching the pty size.
    pub fn start_exec(&mut self, rows: u16, cols: u16, kind: ExecKind) {
        self.restart_ready = false;
        self.review_pending = false;
        self.review_later = false;
        self.moved_on = false;
        self.exec_hidden = false;
        self.exec_kind = kind;
        self.exec = Some(ExecView::new(rows, cols));
    }
    pub fn toggle_terminal(&mut self) {
        let Some(view) = &mut self.exec else { return };
        let Some(d) = &mut view.dashboard else { return };
        view.parser.screen_mut().set_scrollback(0);
        d.opened = false;
        // A dismissed pager must not immediately take the terminal back.
        d.focus = if d.focus == Focus::Terminal {
            d.asking.unwrap_or(Focus::Watch)
        } else {
            Focus::Terminal
        };
    }

    /// See [`ExecView::prime`].
    pub fn prime(&mut self, ready: bool) {
        if let Some(view) = &mut self.exec {
            view.prime(ready);
        }
    }
    pub fn dashboard_mut(&mut self) -> Option<&mut Dashboard> {
        self.exec.as_mut()?.dashboard.as_mut()
    }
    pub fn start_update(&mut self, rows: u16, cols: u16, plan: &ActionPlan, kind: ExecKind) {
        let dashboard = Dashboard::new(plan, self.scan(), cols, self.privilege_tool());
        self.start_exec(rows, cols, kind);
        if let Some(view) = &mut self.exec {
            view.dashboard = Some(dashboard);
        }
    }
    pub fn exec_kind(&self) -> ExecKind {
        self.exec_kind
    }
    pub fn exec_progress(&mut self, exited: usize, total: usize) {
        if let Some(view) = &mut self.exec {
            // The shell can still be draining output after the last exit.
            view.progress = (exited < total).then_some((exited, total));
        }
    }
    /// Feed a chunk of raw pty output into the console's screen.
    pub fn exec_feed(&mut self, bytes: &[u8]) {
        if let Some(view) = &mut self.exec {
            view.feed(bytes);
        }
    }
    pub fn manual_input(&mut self) {
        if let Some(view) = &mut self.exec {
            view.manual_input();
        }
    }
    /// See [`ExecView::scroll`]: keys for the tool, when it is a pager.
    pub fn scroll_exec(&mut self, delta: i16) -> Option<Vec<u8>> {
        self.exec.as_mut()?.scroll(delta)
    }
    /// See [`ExecView::check_prompt`]. Full auto answers updates only.
    pub fn check_prompt(&mut self, now: std::time::Instant) -> Option<&'static str> {
        let auto = self.auto && self.exec_kind == ExecKind::Update;
        self.exec.as_mut()?.check_prompt(now, auto)
    }
    pub fn leave_prompt(&mut self) {
        if let Some(view) = &mut self.exec {
            view.leave_prompt();
        }
    }
    pub fn should_notify(&mut self, now: std::time::Instant) -> bool {
        self.auto && self.exec.as_mut().is_some_and(|v| v.should_notify(now))
    }

    pub fn exec_finish(&mut self, report: ExecutionReport) {
        if let Some(view) = &mut self.exec {
            view.finish(report);
        }
    }
    pub fn exec_is_done(&self) -> bool {
        self.exec.as_ref().is_some_and(|v| v.done.is_some())
    }
    /// Close the console; hand back the final report.
    pub fn take_exec_report(&mut self) -> Option<ExecutionReport> {
        self.exec.take().and_then(|v| v.done)
    }
    /// After the console is dismissed: back to the dashboard with a one-line
    /// summary flash (the result view died with the confirm modal — user
    /// decision 2026-07-08).
    /// After the console is dismissed: back to the dashboard, with the run's
    /// outcome kept in the attention pane until the next run — a flash would
    /// be gone at the next key press (#21).
    /// An ignored source's failure is named, marked, and does not turn the
    /// outcome red (#23).
    pub fn finish_update(
        &mut self,
        report: &ExecutionReport,
        update: &crate::config::schema::Update,
    ) {
        if !self.exec_hidden {
            self.screen = Screen::Dashboard;
        }
        let mut packages = report
            .steps
            .iter()
            .filter(|s| !matches!(s.source_id.as_str(), "pre-hook" | "post-hook"))
            .peekable();
        self.review_pending = self.opts.after_update
            && packages.peek().is_some()
            && packages.all(|s| s.status == crate::executor::StepStatus::Succeeded);
        let failed: Vec<String> = report
            .steps
            .iter()
            .filter_map(|s| match &s.status {
                crate::executor::StepStatus::Failed { .. } => {
                    Some(if update.ignores(&s.source_id) {
                        format!("{} (ignored) failed", s.label)
                    } else {
                        format!("{} failed", s.label)
                    })
                }
                status if status.missing_privilege_tool() => {
                    Some(format!("{} could not run", s.label))
                }
                _ => None,
            })
            .collect();
        // ponytail: retry is the plan narrowed, not a key — `u` stays the
        // only key that runs anything (design §13, 2026-11-21 #22).
        let executed = report.executed();
        // A cancelled run changed nothing, so the plan stays as it was: a
        // cancelled retry must not turn pacman back on.
        if executed > 0
            && !report.steps.iter().any(|s| {
                s.source_id.as_str() == "pre-hook"
                    && s.status != crate::executor::StepStatus::Succeeded
            })
        {
            self.retry.clear();
            for s in &report.steps {
                // A step held back behind a failed pacman (#85) is retried with
                // it, or `u` would rerun pacman and quietly leave aur out.
                let failed = match &s.status {
                    crate::executor::StepStatus::Failed { .. } => !update.ignores(&s.source_id),
                    // Skipped for a reason (no privilege tool) is retried too,
                    // or aur could be retried alone; only a step the run never
                    // reached stays off.
                    crate::executor::StepStatus::Skipped { reason } => reason != "cancelled",
                    _ => false,
                };
                if failed && !self.retry.contains(&s.source_id) {
                    self.retry.push(s.source_id.clone());
                }
            }
            // A step held back (#85) brings every earlier step that did not
            // succeed with it. If pacman's status was lost and reads
            // "cancelled", retry the original pacman step with the helper.
            if let Some(held) = report.steps.iter().position(|s| {
                matches!(&s.status, crate::executor::StepStatus::Skipped { reason }
                    if reason == crate::executor::DB_NOT_FINISHED)
            }) {
                for s in &report.steps[..held] {
                    let unfinished = s.status != crate::executor::StepStatus::Succeeded;
                    if unfinished && !self.retry.contains(&s.source_id) {
                        self.retry.push(s.source_id.clone());
                    }
                }
            }
            // Only the failed sources stay on; a clean run turns every one on.
            for s in &self.scan.sources {
                let on = (self.retry.is_empty() || self.retry.contains(&s.id))
                    && !(s.id == SourceId::aur() && self.aur_notice.is_some());
                self.enabled.insert(s.id.clone(), on);
            }
        }
        self.last_run = Some(if !failed.is_empty() {
            (
                format!("{}{LOG_HINT}", failed.join(", ")),
                report.fatal(|id| update.ignores(id)) > 0,
            )
        } else if executed == 0 {
            ("cancelled — nothing ran".to_string(), false)
        } else {
            (format!("{executed} ok"), false)
        });
    }

    /// The last update's outcome, and whether anything in it failed. While
    /// `u` would run exactly the failed sources, it says so (#22); a toggle
    /// or a source gone from the plan drops the offer.
    pub fn last_run(&self) -> Option<(String, bool)> {
        let (outcome, failed) = self.last_run.as_ref()?;
        let plan: Vec<SourceId> = self
            .update_plan()
            .steps
            .into_iter()
            .filter(|s| s.kind == crate::model::ActionKind::Update)
            .map(|s| s.source_id)
            .collect();
        // While a run is behind the dashboard, `u` shows it instead.
        // While a scan runs, `u` waits for it, so it would retry nothing yet.
        let offer = self.exec.is_none()
            && self.scan_settled()
            && !self.retry.is_empty()
            && plan.iter().all(|id| self.retry.contains(id))
            && self.retry.iter().all(|id| plan.contains(id));
        let outcome = match offer {
            true => {
                let ids: Vec<&str> = self.retry.iter().map(|id| id.0.as_str()).collect();
                outcome.replacen(
                    LOG_HINT,
                    &format!(" · u retries {}{LOG_HINT}", ids.join(", ")),
                    1,
                )
            }
            false => outcome.clone(),
        };
        Some((outcome, *failed))
    }

    // --- migration execution ---
    /// Stage the follow-up removal before the copy run starts; it is only
    /// offered once the run succeeds.
    pub fn stage_removal(&mut self, staged: Option<StagedRemoval>) {
        self.staged_removal = staged;
        self.removal_armed = false;
    }
    /// Dismissing a migrate console: stay on the overlap screen; a clean run
    /// arms `R` (roadmap: user confirms removal only after verifying).
    pub fn finish_migration(&mut self, report: &ExecutionReport) {
        self.screen = Screen::Overlaps;
        if report.steps.is_empty() || report.succeeded() != report.steps.len() {
            self.stage_removal(None);
            self.flash = Some(format!(
                "migration stopped after {} of {} steps (L for the log) — source data untouched",
                report.succeeded(),
                report.steps.len()
            ));
            return;
        }
        let name = self
            .selected_overlap()
            .map(|o| o.display_name.clone())
            .unwrap_or_default();
        if self.staged_removal.is_some() {
            self.removal_armed = true;
            self.flash = Some(format!(
                "copied — launch {name} and verify, then R removes the source (esc keeps it)"
            ));
        } else {
            self.flash = Some(format!("copied — launch {name} and verify"));
        }
    }
    /// The armed removal plan, if a successful migration staged one.
    pub fn armed_removal(&self) -> Option<&StagedRemoval> {
        self.selected_overlap()?;
        self.removal_armed.then_some(self.staged_removal.as_ref())?
    }
    pub fn is_removal_armed(&self) -> bool {
        self.removal_armed
    }
    /// Keep the source side: disarm and say where the backup lives.
    pub fn disarm_removal(&mut self) {
        if let Some(staged) = self.staged_removal.take() {
            self.removal_armed = false;
            self.flash = Some(staged.backup.map_or_else(
                || "source kept".to_string(),
                |dir| format!("source kept — backup at {dir}"),
            ));
        }
    }
    /// Dismissing a removal console: report and disarm; the caller rescans.
    pub fn finish_removal(&mut self, report: &ExecutionReport) {
        self.screen = Screen::Overlaps;
        let backup = self.staged_removal.take().and_then(|s| s.backup);
        self.removal_armed = false;
        self.flash = Some(if report.failed() > 0 {
            "removal FAILED (L for the log) — nothing else was touched".to_string()
        } else if let Some(backup) = backup {
            format!("migration complete — backup kept at {backup}")
        } else {
            "migration complete".into()
        });
    }

    // --- package list ---
    /// Dashboard Enter: open the selected source's package list.
    pub fn open_packages(&mut self) {
        let Some(source) = self.dash_source() else {
            return;
        };
        self.pkg_source = Some(source.id.clone());
        self.pkg_cursor = 0;
        self.pkg_offset = 0;
        self.pkg_filter.clear();
        self.filter_active = false;
        self.preview_scroll = None;
        self.screen = Screen::Packages;
    }

    pub fn pkg_source(&self) -> Option<&SourceId> {
        self.pkg_source.as_ref()
    }
    /// The render side selects by `pkg_row_index()`; tests assert the raw
    /// package-space cursor through this.
    #[cfg_attr(not(test), expect(dead_code))]
    pub fn pkg_cursor(&self) -> usize {
        self.pkg_cursor
    }
    /// Is the open package list a Flatpak source? Only there does `kind`
    /// (app vs runtime) carry information — see `render_package_table`.
    pub fn pkg_source_is_flatpak(&self) -> bool {
        self.pkg_source
            .as_ref()
            .is_some_and(|s| s == &SourceId::flatpak())
    }
    /// What the current filter matched on, best field first, with a count
    /// each. A row that hit on its description says nothing on its own — the
    /// filter line is where that gets explained (#58).
    pub fn filter_fields(&self) -> Vec<(MatchField, usize)> {
        if self.pkg_filter.is_empty() {
            return Vec::new();
        }
        let Some(source) = &self.pkg_source else {
            return Vec::new();
        };
        let mut counts: Vec<(MatchField, usize)> = Vec::new();
        for p in self.scan.packages.iter().filter(|p| &p.source_id == source) {
            let Some((field, _)) = pkg_match(&self.pkg_filter, p) else {
                continue;
            };
            match counts.iter_mut().find(|(f, _)| *f == field) {
                Some((_, n)) => *n += 1,
                None => counts.push((field, 1)),
            }
        }
        counts.sort_by_key(|&(f, _)| f);
        counts
    }

    pub fn pkg_filter(&self) -> &str {
        &self.pkg_filter
    }
    pub fn open_search(&mut self, sources: impl FnOnce() -> ScanResult) {
        let view = self
            .search
            .get_or_insert_with(|| super::search::SearchView::new(sources()));
        view.start_typing();
        self.screen = Screen::Search;
    }
    pub fn search_move(&mut self, delta: i32) {
        if let Some(view) = &mut self.search {
            view.move_by(delta);
        }
    }
    fn search_source(&mut self, delta: i32) {
        if let Some(view) = &mut self.search {
            view.next_source(delta);
        }
    }
    pub fn close_search(&mut self) {
        self.screen = Screen::Dashboard;
    }

    pub fn is_filter_active(&self) -> bool {
        self.filter_active
    }
    /// The reader's own split, in columns given to the pane — so `[` (divider
    /// left, wider pane) is positive and `]` is negative. Bounded so neither
    /// side can be squeezed to nothing; the render clamps again against the
    /// real width.
    pub fn resize_pane(&mut self, delta: i16) {
        self.pane_bias = (self.pane_bias + delta).clamp(-30, 60);
    }

    pub fn pane_bias(&self) -> i16 {
        self.pane_bias
    }

    /// Does this package (of the open source) have a pending update?
    pub fn pkg_pending(&self, name: &str) -> bool {
        match &self.pkg_source {
            Some(src) => self
                .scan
                .updates
                .iter()
                .any(|u| &u.source_id == src && u.package_name == name),
            None => false,
        }
    }

    /// The install-reason group a package belongs to (`Reason` sort). Flatpak
    /// apps scan with an Unknown reason — they group as "apps", not
    /// "unknown" (that label is a pacman data gap).
    fn reason_group(p: &Package) -> &'static str {
        // Flatpak records no install reason, so the group that would say
        // "unknown" says something true instead: which installation it is in
        // (design §13, 2026-09-07 — flatpak is one source, two installations).
        if let Some(scope) = p.scope {
            return match (scope, p.runtime) {
                (crate::model::FlatpakScope::User, false) => "user apps",
                (crate::model::FlatpakScope::User, true) => "user runtimes",
                (crate::model::FlatpakScope::System, false) => "system apps",
                (crate::model::FlatpakScope::System, true) => "system runtimes",
            };
        }
        if p.runtime {
            "runtimes"
        } else {
            match p.install_reason {
                crate::model::InstallReason::Explicit => "explicit",
                crate::model::InstallReason::Dependency => "dependencies",
                crate::model::InstallReason::Unknown => {
                    if p.source_id == SourceId::pacman() {
                        "unknown"
                    } else {
                        "apps"
                    }
                }
            }
        }
    }

    /// The open source's packages in display order, grouped for the active
    /// sort. An empty label means "no header row". Fuzzy filtering overrides
    /// the sort with score order.
    fn grouped(&self) -> Vec<(&'static str, Vec<&Package>)> {
        let Some(source) = &self.pkg_source else {
            return Vec::new();
        };
        let mut pkgs: Vec<&Package> = self
            .scan
            .packages
            .iter()
            .filter(|p| &p.source_id == source)
            .collect();
        if !self.pkg_filter.is_empty() {
            let mut scored: Vec<(MatchField, fuzzy::Score, &Package)> = pkgs
                .into_iter()
                .filter_map(|p| pkg_match(&self.pkg_filter, p).map(|(f, s)| (f, s, p)))
                .collect();
            // Field first, then the match's own score: a name hit outranks a
            // description hit however well the description scored.
            scored.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.2.name.cmp(&b.2.name))
            });
            return vec![("", scored.into_iter().map(|(_, _, p)| p).collect())];
        }
        pkgs.sort_by(|a, b| a.name.cmp(&b.name));
        // A cached index found no update for these; that is not the same as
        // knowing they are current (#17).
        let rest_label = if self
            .scan
            .sources
            .iter()
            .any(|s| &s.id == source && s.counts_floor())
        {
            "no update found"
        } else {
            "up to date"
        };
        match self.pkg_sort {
            PkgSort::Name => vec![("", pkgs)],
            PkgSort::Size => {
                let by_size = |a: &&Package, b: &&Package| {
                    b.size_bytes
                        .unwrap_or(0)
                        .cmp(&a.size_bytes.unwrap_or(0))
                        .then_with(|| a.name.cmp(&b.name))
                };
                // Size answers "what is worth looking at", but a pending
                // update is worth looking at whatever it weighs.
                let (mut pending, mut rest): (Vec<_>, Vec<_>) =
                    pkgs.into_iter().partition(|p| self.pkg_pending(&p.name));
                pending.sort_by(by_size);
                rest.sort_by(by_size);
                if pending.is_empty() {
                    vec![("", rest)]
                } else {
                    vec![("pending updates", pending), (rest_label, rest)]
                }
            }
            PkgSort::UpdatesFirst => {
                let (pending, rest): (Vec<_>, Vec<_>) =
                    pkgs.into_iter().partition(|p| self.pkg_pending(&p.name));
                if pending.is_empty() {
                    // Nothing pending: headers would be noise.
                    vec![("", rest)]
                } else {
                    vec![("pending updates", pending), (rest_label, rest)]
                }
            }
            PkgSort::Reason => {
                let mut out = Vec::new();
                for group in [
                    "explicit",
                    "dependencies",
                    "user apps",
                    "user runtimes",
                    "system apps",
                    "system runtimes",
                    "apps",
                    "runtimes",
                    "unknown",
                ] {
                    let members: Vec<&Package> = pkgs
                        .iter()
                        .copied()
                        .filter(|p| Self::reason_group(p) == group)
                        .collect();
                    if !members.is_empty() {
                        out.push((group, members));
                    }
                }
                out
            }
        }
    }

    /// Packages of the open source in display order (the cursor's domain —
    /// headers are a render concern, see `pkg_rows`).
    pub fn visible_packages(&self) -> Vec<&Package> {
        self.grouped().into_iter().flat_map(|(_, v)| v).collect()
    }

    /// Renderable rows: packages in display order with dim section headers
    /// interleaved (only labeled, non-empty groups get one).
    pub fn pkg_rows(&self) -> Vec<PkgRow<'_>> {
        let mut out = Vec::new();
        for (label, members) in self.grouped() {
            if !label.is_empty() {
                out.push(PkgRow::Header(label, members.len()));
            }
            out.extend(members.into_iter().map(PkgRow::Pkg));
        }
        out
    }

    /// The table-row index of the cursor's package (accounts for the header
    /// rows above it) — feeds the table selection and the scrolloff math.
    pub fn pkg_row_index(&self, rows: &[PkgRow<'_>]) -> usize {
        let mut pkgs_seen = 0;
        for (i, row) in rows.iter().enumerate() {
            if let PkgRow::Pkg(_) = row {
                if pkgs_seen == self.pkg_cursor {
                    return i;
                }
                pkgs_seen += 1;
            }
        }
        0
    }

    pub fn pkg_sort(&self) -> PkgSort {
        self.pkg_sort
    }

    /// `s`: next sort mode; the cursor snaps home (the list reorders).
    pub fn cycle_sort(&mut self) {
        self.pkg_sort = self.pkg_sort.next();
        self.pkg_cursor = 0;
        self.pkg_offset = 0;
    }

    /// Total packages of the open source, unfiltered (for the "n of N" line).
    pub fn pkg_total(&self) -> usize {
        match &self.pkg_source {
            Some(source) => self
                .scan
                .packages
                .iter()
                .filter(|p| &p.source_id == source)
                .count(),
            None => 0,
        }
    }

    /// Header summary for the open source: (explicit, dependencies, runtimes,
    /// total size in bytes).
    pub fn pkg_summary(&self) -> (usize, usize, usize, u64) {
        let Some(source) = &self.pkg_source else {
            return (0, 0, 0, 0);
        };
        let mut explicit = 0;
        let mut deps = 0;
        let mut runtimes = 0;
        let mut bytes = 0u64;
        for p in self.scan.packages.iter().filter(|p| &p.source_id == source) {
            match p.install_reason {
                crate::model::InstallReason::Explicit => explicit += 1,
                crate::model::InstallReason::Dependency => deps += 1,
                crate::model::InstallReason::Unknown => {}
            }
            if p.runtime {
                runtimes += 1;
            }
            bytes += p.size_bytes.unwrap_or(0);
        }
        (explicit, deps, runtimes, bytes)
    }

    fn can_hold(scan: &ScanResult, name: &str) -> bool {
        // IgnorePkg accepts patterns and paru splits commas. Accept literal names only.
        scan.aur_helper.helper() == Some(crate::providers::aur::AurHelper::Paru)
            && scan.aur_only.contains(name)
            && !name.is_empty()
            && !name.starts_with(['-', '.'])
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"@_+.-".contains(&c))
            && scan
                .packages
                .iter()
                .any(|p| p.source_id == SourceId::aur() && p.foreign && p.name == name)
    }

    pub fn hold_candidate(&self) -> Option<&str> {
        let p = self.selected_package()?;
        (self.scan_settled()
            && p.source_id == SourceId::aur()
            && Self::can_hold(&self.scan, &p.name))
        .then_some(p.name.as_str())
    }

    pub fn toggle_hold(&mut self) {
        let Some(name) = self.hold_candidate().map(str::to_owned) else {
            return;
        };
        if !self.aur_holds.remove(&name) {
            self.aur_holds.insert(name);
        }
    }

    /// The plan `b` runs: the selected AUR package, built again (#35).
    pub fn rebuild_plan(&self) -> Option<ActionPlan> {
        let p = self.selected_package()?;
        let helper = self.scan.aur_helper.helper()?;
        (p.source_id == SourceId::aur())
            .then(|| crate::planner::plan_rebuild(helper, std::slice::from_ref(&p.name)))
    }

    /// The plan `R` runs: remove the package whose why report is on screen
    /// (#48). An error is the reason there is none.
    pub fn remove_plan(&self) -> Result<ActionPlan, String> {
        let (pkg, report) = match self.screen {
            Screen::Packages if self.why_scroll.is_some() => {
                (self.selected_package(), self.why_report())
            }
            Screen::Cleanup if self.cleanup_why => {
                let name = self.selected_orphan().unwrap_or_default();
                let alpm = [SourceId::pacman(), SourceId::aur()];
                let mut packages = self.scan.packages.iter();
                (
                    packages.find(|p| p.name == name && alpm.contains(&p.source_id)),
                    self.cleanup_why_report(),
                )
            }
            Screen::Cleanup => return Err("read why it is there first (enter), then R".into()),
            _ => return Err("nothing here to remove".into()),
        };
        let (Some(pkg), Some(WhyReport::Found(why))) = (pkg, report) else {
            return Err("no package selected".into());
        };
        // An unfinished or failed scan can miss the package that needs it.
        let failed = |s: &Source| s.id == pkg.source_id && s.scan_error.is_some();
        if !self.scan_settled()
            || !self.source_counted(&pkg.source_id)
            || self.scan.sources.iter().any(failed)
        {
            return Err("removal needs a finished scan (r on the dashboard)".into());
        }
        crate::planner::plan_remove(&why, pkg)
    }

    /// The plan `p` runs on the cleanup screen (#42).
    pub fn clean_pacman_plan(&self) -> Result<ActionPlan, String> {
        (self.screen == Screen::Cleanup)
            .then(|| crate::planner::plan_clean_pacman(&self.scan.cache_sizes))
            .flatten()
            .ok_or_else(|| "nothing in pacman's cache to clean".into())
    }

    /// The plan `a` runs on the cleanup screen (#42).
    pub fn clean_aur_plan(&self) -> Result<ActionPlan, String> {
        let cached = self.scan.cache_sizes.aur_cache_bytes.unwrap_or(0) > 0;
        (self.screen == Screen::Cleanup && cached)
            .then(|| self.scan.aur_helper.helper())
            .flatten()
            .map(crate::planner::plan_clean_aur)
            .ok_or_else(|| "no AUR build files to clean".into())
    }

    /// Back from a rebuild, removal or cache clean. Answering "no" to the
    /// tool also ends here, so this does not call it a failure.
    pub fn finish_one(&mut self, report: &ExecutionReport) {
        let (_, what) = self.exec_kind.words();
        self.why_scroll = None;
        self.cleanup_why = false;
        self.flash = Some(if report.failed() > 0 {
            format!("{what} did not finish (L for the log)")
        } else if report.skipped() > 0 && report.executed() > 0 {
            format!("{what} did not finish")
        } else if report.skipped() > 0 {
            format!("{what} did not run")
        } else {
            format!("{what} done")
        });
    }

    pub fn selected_package(&self) -> Option<&Package> {
        self.visible_packages().get(self.pkg_cursor).copied()
    }

    /// The why report for the row under the cursor (feeds the side pane).
    pub fn why_report(&self) -> Option<WhyReport> {
        Some(self.why_for(self.selected_package()?))
    }

    pub(super) fn why_for(&self, pkg: &Package) -> WhyReport {
        let mut report = analyzer::why_package(&self.scan, &self.graph, pkg, self.opts.why_depth);
        if self.scan.capabilities(&pkg.source_id).dependency_graph {
            analyzer::cached::annotate(
                &mut report,
                &self.scan,
                self.history.get_or_init(load_history),
                self.privilege_tool(),
            );
        }
        report
    }

    /// One line of install history for `name`: when it arrived, how often it
    /// has moved since (#8). `None` when the log tail says nothing about it —
    /// which is not the same as "never installed", so the pane omits the row
    /// rather than claiming anything.
    pub fn package_history(&self, name: &str) -> Option<String> {
        let transactions = self.history.get_or_init(load_history);
        analyzer::history::package_summary(transactions, name)
    }

    /// Seed the history cache, so a test never reads `/var/log`.
    #[cfg(test)]
    pub fn set_history(&mut self, log: &str) {
        let _ = self.history.set(analyzer::history::parse(log));
    }

    /// Move the package cursor by `delta` rows (±1 nav, ±20 page), clamped.
    pub fn pkg_move(&mut self, delta: i32) {
        let len = self.visible_packages().len();
        if len == 0 {
            self.pkg_cursor = 0;
            self.pkg_offset = 0;
            return;
        }
        let next = self.pkg_cursor as i64 + delta as i64;
        self.pkg_cursor = next.clamp(0, len as i64 - 1) as usize;
        self.sync_pkg_offset();
    }

    /// Told by the event loop how many table body rows fit — the offset math
    /// needs the viewport, and render fns never mutate.
    pub fn set_pkg_viewport(&mut self, rows: usize) {
        if self.pkg_viewport != rows {
            self.pkg_viewport = rows;
            self.sync_pkg_offset();
        }
    }

    pub fn pkg_offset(&self) -> usize {
        self.pkg_offset
    }

    fn sync_pkg_offset(&mut self) {
        // Row space, not package space — header rows scroll like any other.
        let rows = self.pkg_rows();
        self.pkg_offset = scrolloff(
            self.pkg_offset,
            self.pkg_row_index(&rows),
            rows.len(),
            self.pkg_viewport,
        );
    }

    pub fn start_filter(&mut self) {
        self.filter_active = true;
    }
    pub fn filter_push(&mut self, c: char) {
        self.pkg_filter.push(c);
        self.pkg_cursor = 0; // results reorder; snap to the best hit
        self.pkg_offset = 0;
    }
    pub fn filter_pop(&mut self) {
        self.pkg_filter.pop();
        self.clamp_pkg_cursor();
    }
    /// Enter: keep the query, return focus to the list.
    pub fn filter_accept(&mut self) {
        self.filter_active = false;
    }
    /// Esc while typing: drop the query entirely.
    pub fn filter_cancel(&mut self) {
        self.filter_active = false;
        self.pkg_filter.clear();
        self.clamp_pkg_cursor();
    }

    /// On the package list, expand the permanent pane to read long reports.
    pub fn toggle_why(&mut self) {
        match self.screen {
            Screen::Packages if self.selected_package().is_some() => self.why_scroll = Some(0),
            Screen::Storage if !self.storage.is_empty() => {
                self.storage_detail = !self.storage_detail
            }
            Screen::Cleanup => self.cleanup_why = !self.cleanup_why,
            // The overlap screen's detail toggle is the migration report.
            Screen::Overlaps if self.selected_overlap().is_some() => {
                self.migration_scroll = 0;
                self.overlap_migrate = !self.overlap_migrate;
                self.migrate_direction = None;
            }
            _ => {}
        }
    }

    /// Esc on the list unwinds one layer at a time: why pane → filter → back.
    pub fn back_packages(&mut self) {
        if self.why_scroll.take().is_some() || self.preview_scroll.take().is_some() {
            return;
        }
        if !self.pkg_filter.is_empty() {
            self.pkg_filter.clear();
            self.clamp_pkg_cursor();
        } else {
            self.screen = Screen::Dashboard;
        }
    }

    fn clamp_pkg_cursor(&mut self) {
        let len = self.visible_packages().len();
        self.pkg_cursor = self.pkg_cursor.min(len.saturating_sub(1));
        self.sync_pkg_offset();
    }
}

/// Rows the cursor keeps between itself and the viewport edges (vim
/// `scrolloff`): scrolling down parks it MARGIN rows above the bottom, and
/// reversing walks it up through the view before the list scrolls again.
const SCROLL_MARGIN: usize = 4;

/// Next scroll offset for a cursor list with a scroll margin. Pure: previous
/// offset in, new offset out; clamps to the list bounds so short lists and
/// tiny viewports degrade to no scrolling.
fn scrolloff(offset: usize, cursor: usize, len: usize, viewport: usize) -> usize {
    if viewport == 0 || len <= viewport {
        return 0;
    }
    // A viewport shorter than 2×margin+1 can't honor the full margin; shrink
    // it so the clamp bounds never cross.
    let margin = SCROLL_MARGIN.min(viewport.saturating_sub(1) / 2);
    let min = (cursor + margin + 1).saturating_sub(viewport); // cursor ≥ margin from the bottom
    let max = cursor.saturating_sub(margin); // cursor ≥ margin from the top
    offset.clamp(min, max).min(len - viewport)
}

/// The orphans, the build-only ones last, and what those were built for.
fn orphans_of(
    graph: &DepGraph,
    scan: &ScanResult,
    ignore: &[String],
) -> (Vec<String>, std::collections::BTreeMap<String, Vec<String>>) {
    let mut orphans = graph.orphans_ignoring(scan, ignore);
    let build_only = DepGraph::build_only(scan, &orphans);
    orphans.sort_by_key(|name| build_only.contains_key(name));
    (orphans, build_only)
}

/// Detected overlaps at or above the configured confidence floor.
fn derive_overlaps(scan: &ScanResult, opts: &AppOptions) -> Vec<OverlapCandidate> {
    analyzer::detect_overlaps(scan, &opts.overlap_ignore, &opts.extra_mappings)
        .into_iter()
        .filter(|o| opts.min_confidence.allows(o.confidence))
        .collect()
}

const LOG_HINT: &str = " · L for the log";

fn default_toggles(scan: &ScanResult) -> HashMap<SourceId, bool> {
    scan.sources.iter().map(|s| (s.id.clone(), true)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CacheSizes, InstallReason, Package, PendingUpdate, SCHEMA_VERSION, Source, SourceId,
        SourceKind,
    };
    use crate::tui::theme::Theme;
    use chrono::Utc;

    fn pkg(name: &str, source: SourceId) -> Package {
        Package {
            installation: None,
            flatpak_ref: None,
            repo_version: None,
            scope: None,
            name: name.to_string(),
            version: "1".to_string(),
            source_id: source,
            install_reason: InstallReason::Unknown,
            size_bytes: None,
            description: None,
            depends_on: Vec::new(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: Vec::new(),
            runtime: false,
            foreign: false,
            signed: true,
            packager: None,
        }
    }

    fn upd(name: &str, source: SourceId) -> PendingUpdate {
        PendingUpdate {
            package_name: name.to_string(),
            current_version: "1".to_string(),
            available_version: "2".to_string(),
            source_id: source,
            size: Default::default(),
        }
    }

    fn three_sources() -> Vec<Source> {
        vec![
            Source {
                id: SourceId::pacman(),
                kind: SourceKind::Pacman,
                available: true,
                last_scanned: Some(Utc::now()),
                accurate_updates: true,
                scan_error: None,
            },
            Source {
                id: SourceId::flatpak(),
                kind: SourceKind::Flatpak,
                available: true,
                last_scanned: Some(Utc::now()),
                accurate_updates: true,
                scan_error: None,
            },
            // Third row: a source that is configured but cannot run — no
            // helper on PATH. It used to be flatpak-system, back when a
            // scope was a source of its own.
            Source {
                id: SourceId::aur(),
                kind: SourceKind::Aur,
                available: false,
                last_scanned: None,
                accurate_updates: true,
                scan_error: None,
            },
        ]
    }

    fn scan_with_sources(sources: Vec<Source>) -> ScanResult {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources,
            packages: vec![
                pkg("a", SourceId::pacman()),
                pkg("b", SourceId::pacman()),
                Package {
                    scope: Some(crate::model::FlatpakScope::User),
                    ..pkg("org.x.App", SourceId::flatpak())
                },
            ],
            updates: vec![upd("a", SourceId::pacman())],
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: CacheSizes {
                paccache: "paccache -rk3".into(),
                ..CacheSizes::default()
            },
            flatpak_profile_sizes: Default::default(),
            profile_dir_sizes: Default::default(),
            aur_helper: crate::providers::aur::HelperChoice::Detected(
                crate::providers::aur::AurHelper::Paru,
            ),
            kernel: None,
            pacfiles: Vec::new(),
            stale_processes: Vec::new(),
            repo_arch: Default::default(),
            news: Vec::new(),
            mirror: None,
            overlap_failures: Default::default(),
            build_deps: Default::default(),
            check_ms: Default::default(),
            shadows: Vec::new(),
        }
    }

    fn app() -> App {
        let mut scan = scan_with_sources(three_sources());
        scan.packages.push(pkg("foreign", SourceId::aur()));
        App::new(scan, Theme::none(), AppOptions::test())
    }

    #[test]
    fn only_the_prime_gets_a_field_and_a_pager_always_gets_the_terminal() {
        let mut a = app();
        a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
        let d = a.dashboard_mut().unwrap();
        let prompt = "[sudo] password for user:";
        assert_eq!(d.field(prompt, false), None);
        d.prime = true;
        assert_eq!(d.field(prompt, false), Some(Focus::Password));
        assert_eq!(d.field(prompt, true), None);
        assert_eq!(d.field("Verification code:", false), None);
        d.prime = false;
        a.exec_feed(b"[sudo] password for user: ");
        a.check_prompt(std::time::Instant::now() + full_auto::QUIET);
        assert_eq!(a.input_mode(), InputMode::Live(Focus::Ask), "a tool's own");
        a.toggle_terminal();
        assert_eq!(a.input_mode(), InputMode::Live(Focus::Terminal));
        a.toggle_terminal();
        assert_eq!(a.input_mode(), InputMode::Live(Focus::Ask));
        a.hide_exec();
        assert_eq!(a.input_mode(), InputMode::Dashboard);
        a.show_exec();
        assert_eq!(a.input_mode(), InputMode::Live(Focus::Ask));
        a.exec_feed(b"\x1b[?1049hPKGBUILD");
        a.check_prompt(std::time::Instant::now() + full_auto::QUIET);
        a.exec_feed(b"\r\n");
        a.check_prompt(std::time::Instant::now() + full_auto::QUIET);
        assert_eq!(a.input_mode(), InputMode::Live(Focus::Terminal));
    }

    #[test]
    fn an_answered_question_gives_the_picture_back() {
        let mut a = app();
        a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
        let quiet = || std::time::Instant::now() + full_auto::QUIET;
        let live = |focus| InputMode::Live(focus);
        a.exec_feed(b":: Replace one with two? [Y/n] ");
        a.check_prompt(quiet());
        assert_eq!(a.input_mode(), live(Focus::Ask));
        a.manual_input();
        a.exec_feed(b"y");
        assert_eq!(a.input_mode(), live(Focus::Ask), "enter is still to come");
        // The terminal and back, with an answer half typed.
        a.toggle_terminal();
        a.toggle_terminal();
        assert_eq!(a.input_mode(), live(Focus::Ask));
        a.exec_feed(b"\r\n");
        assert_eq!(a.input_mode(), live(Focus::Watch));
        // less without its own screen: enter scrolls it.
        a.exec_feed(b"line\r\n:");
        a.check_prompt(quiet());
        a.exec_feed(b"\rmore\r\n:");
        assert_eq!(a.input_mode(), live(Focus::Terminal));
        // The next question takes the panel back, and so does plain output.
        a.exec_feed(b"\r\n:: Proceed with installation? [Y/n]: ");
        a.check_prompt(quiet());
        assert_eq!(a.input_mode(), live(Focus::Ask));
        a.exec_feed(b"\r\nline\r\n:");
        a.check_prompt(quiet());
        a.exec_feed(b"\r\nbuilding\r\n");
        a.check_prompt(quiet());
        assert_eq!(a.input_mode(), live(Focus::Watch));
        // Opened by hand: it stays, whatever is asked in it.
        a.toggle_terminal();
        a.exec_feed(b"\r\nRemove make dependencies? [y/N] ");
        a.check_prompt(quiet());
        a.exec_feed(b"n\r\n");
        assert_eq!(a.input_mode(), live(Focus::Terminal));
    }

    #[test]
    fn a_clear_question_takes_keys_at_once_and_full_auto_still_waits() {
        let soon = |a: &App| a.exec().unwrap().quiet_since + CLEAR_QUIET;
        let mut a = app();
        a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
        a.exec_feed(b"\r\n[sudo] password for me: ");
        a.check_prompt(soon(&a));
        assert_eq!(
            a.input_mode(),
            InputMode::Live(Focus::Watch),
            "not ours yet"
        );
        a.dashboard_mut().unwrap().prime = true;
        a.check_prompt(soon(&a));
        assert_eq!(a.input_mode(), InputMode::Live(Focus::Password));
        a.dashboard_mut().unwrap().prime = false;
        for (text, at_once) in [
            ("\r\n:: Import key? [Y/n] ", true),
            ("\r\n:: Proceed with installation? [Y/n]: ", true),
            // No plan behind it yet: it may still arrive.
            ("\r\n:: Proceed with installation? [Y/n] ", false),
            ("\r\nnotes:", false),
        ] {
            a.exec_feed(text.as_bytes());
            a.check_prompt(soon(&a));
            let asking = a.input_mode() == InputMode::Live(Focus::Ask);
            assert_eq!(asking, at_once, "{text}");
        }
        a.auto = true;
        a.exec_feed(b"\r\n:: Proceed with installation? [Y/n]: ");
        assert_eq!(a.check_prompt(soon(&a)), None);
        assert_eq!(a.input_mode(), InputMode::Live(Focus::Watch));
        let quiet = a.exec().unwrap().quiet_since + full_auto::QUIET;
        assert_eq!(a.check_prompt(quiet), Some("paru"));
    }

    #[test]
    fn only_a_complete_live_pacman_plan_accepts_an_inline_answer() {
        let mut a = app();
        a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
        let d = a.dashboard_mut().unwrap();
        d.status("0 running\n1 background\n", vec![(1, "compiling".into())]);
        assert!(d.lanes[0].start.is_some() && d.lanes[1].start.is_some());
        assert_eq!(d.lanes[1].last, "compiling");
        let ask = ":: Proceed with installation? [Y/n]";
        d.feed(b":: Starting full system upgrade...\r\nPackage (2)  Old Version  New Version\r\nextra/one 1 2 0 MiB\r\n:: Proceed with installation? [Y/n] ");
        assert_eq!(d.field(ask, false), None);
        d.feed(b"\r\nextra/two 3 4 0 MiB\r\n:: Proceed with installation? [Y/n] ");
        assert_eq!(d.field(ask, false), Some(Focus::Proceed));
        assert_eq!(d.field("Replace one? [Y/n]", false), None);
        d.status("0 running\n1 background\n0 0\n1 2\n", Vec::new());
        assert_eq!(d.field(ask, false), None);
        assert!(matches!(
            d.lanes[1].result,
            Some(crate::executor::StepStatus::Failed { .. })
        ));
    }

    /// A list that leaves something out is not the whole plan.
    #[test]
    fn a_name_list_short_of_its_count_is_not_a_plan() {
        for (list, whole) in [
            ("Packages (2) one-1-1  two-2-1", true),
            ("Packages (2) one-1-1\r\n             two-2-1", true),
            ("Packages (2) one-1-1  old-2-1 [removal]", false),
            (
                "Packages (2) one-1-1\r\n             old-2-1 [removal]",
                false,
            ),
        ] {
            let mut a = app();
            a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
            let d = a.dashboard_mut().unwrap();
            d.status("0 running\n", Vec::new());
            let ask = ":: Proceed with installation? [Y/n]";
            d.feed(format!("{list}\r\n\r\n{ask} ").as_bytes());
            assert_eq!(d.field(ask, false).is_some(), whole, "{list}");
        }
    }

    /// A question on screen while the user reads older output: the live line
    /// decides, in both directions.
    #[test]
    fn scrolling_back_never_changes_which_question_is_answered() {
        let asks = b":: Proceed with installation? [Y/n] ";
        let mut app = app();
        app.auto = true;
        app.start_exec(5, 80, ExecKind::Update);
        app.exec_feed(b"1\r\n2\r\n");
        app.exec_feed(asks);
        app.exec_feed(b"\r\n4\r\n5\r\n6\r\nworking");
        let row = |app: &App| {
            let screen = app.exec().unwrap().parser.screen();
            screen.rows(0, 80).last().unwrap()
        };
        app.scroll_exec(-2);
        assert_eq!(app.exec().unwrap().parser.screen().scrollback(), 2);
        assert_ne!(row(&app), "working");
        let later = std::time::Instant::now() + std::time::Duration::from_secs(5);
        assert_eq!(app.check_prompt(later), None, "an old question");
        app.exec_feed(b"\r\n");
        app.exec_feed(asks);
        app.scroll_exec(-2);
        let back = app.exec().unwrap().parser.screen().scrollback();
        assert_eq!(app.check_prompt(later), Some("pacman"));
        assert_eq!(app.exec().unwrap().parser.screen().scrollback(), back);
        app.manual_input();
        assert_eq!(app.exec().unwrap().parser.screen().scrollback(), 0);
        // A pager gets keys, the finished run scrolls.
        app.exec_feed(b"\x1b[?1049hPKGBUILD");
        assert_eq!(app.scroll_exec(2), Some(b"\x1b[B\x1b[B".to_vec()));
    }

    // --- dashboard (unchanged behavior) ---
    #[test]
    fn shared_pty_prompts_always_stay_manual() {
        let mut app = app();
        for text in [
            "Password:",
            "(END)",
            "\x1b[?1049hPKGBUILD",
            "Review PKGBUILDs? [Y/n]",
            "Proceed? [y/N]",
            "Replace a? [Y/n]",
            "Remove conflicting package? [Y/n]",
            "Import PGP key? [Y/n]",
            "Enter a number (default=1):",
            "Fortfahren? [J/n]",
            "Skip these packages? [Y/n]",
            "Delete corrupted file? [Y/n]",
            "Package (2)\r\ncore/a 1 2\r\n:: Proceed with installation? [Y/n] ",
            "a [removal]\r\n:: Proceed with installation? [Y/n] ",
            "build script\r\n:: Proceed with installation? [Y/n] ",
            "scriptlet\r\n:: Proceed with download? [Y/n] ",
            ":: Proceed with installation? [Y/n] ",
        ] {
            app.start_exec(24, 80, ExecKind::Update);
            app.exec_feed(text.as_bytes());
            let now = app.exec().unwrap().quiet_since;
            app.check_prompt(now);
            assert!(app.exec().unwrap().waiting.is_none());
            let later = now + std::time::Duration::from_secs(1);
            app.check_prompt(later);
            assert!(app.exec().unwrap().waiting.is_some(), "{text}");
            app.exec_feed(b"\x1b[0m");
            assert!(app.exec().unwrap().waiting.is_some());
            app.manual_input();
            app.check_prompt(later);
            assert!(app.exec().unwrap().waiting.is_none());
        }
    }

    /// Full auto answers one question, once, and hands every other one back
    /// (#27, design §3).
    #[test]
    fn full_auto_answers_only_the_routine_question() {
        let mut app = app();
        let ask = |app: &mut App, text: &str| {
            app.start_exec(24, 80, app.exec_kind);
            app.exec_feed(text.as_bytes());
            let later = app.exec().unwrap().quiet_since + std::time::Duration::from_secs(1);
            (app.check_prompt(later), app.check_prompt(later))
        };
        let pacman = "Packages (1) a-2\r\n\r\n:: Proceed with installation? [Y/n] ";
        assert_eq!(ask(&mut app, pacman), (None, None), "off by default");
        assert!(app.exec().unwrap().waiting.is_some());

        app.auto = true;
        assert_eq!(ask(&mut app, pacman), (Some("pacman"), None));
        let paru = ":: Proceed with installation? [Y/n]: ";
        assert_eq!(ask(&mut app, paru), (Some("paru"), None));
        for text in [
            ":: Replace a with extra/b? [Y/n] ",
            ":: a-1 and b-1 are in conflict. Remove b? [y/N] ",
            ":: Import PGP key 0123, \"A\"? [Y/n] ",
            ":: File a.pkg.tar.zst is corrupted. Do you want to delete it? [Y/n] ",
            ":: Proceed to review? [Y/n]: ",
            "Enter a number (default=1): ",
            "x :: Proceed with installation? [Y/n] ",
            "\x1b[?1049h:: Proceed with installation? [Y/n] ",
            "[sudo] password for a: ",
        ] {
            assert_eq!(ask(&mut app, text), (None, None), "{text}");
            assert!(app.exec().unwrap().waiting.is_some(), "{text}");
        }
        app.exec_kind = ExecKind::Removal;
        assert_eq!(ask(&mut app, pacman), (None, None), "updates only");
    }

    #[test]
    fn a_stopped_full_auto_run_notifies_once_per_question() {
        let mut app = app();
        app.auto = true;
        app.start_exec(24, 80, ExecKind::Update);
        app.exec_feed(b":: Replace a with extra/b? [Y/n] ");
        let at = |app: &App, s| app.exec().unwrap().quiet_since + std::time::Duration::from_secs(s);
        app.check_prompt(at(&app, 1));
        assert!(!app.should_notify(at(&app, 5)), "still likely watching");
        assert!(app.should_notify(at(&app, 11)));
        assert!(!app.should_notify(at(&app, 30)));
        app.exec_feed(b"y\r\n:: Replace c with extra/d? [Y/n] ");
        app.check_prompt(at(&app, 1));
        assert!(app.should_notify(at(&app, 11)), "a new question");
    }

    #[test]
    fn auto_settings_change_the_next_plan_and_name_their_config_keys() {
        let mut app = app();
        app.open_auto();
        assert_eq!(app.input_mode(), InputMode::AutoSettings);
        let before = app.auto_settings();
        for key in [
            AutoKey::Parallel,
            AutoKey::Restarts,
            AutoKey::Sudo,
            AutoKey::Notify,
            AutoKey::Cleanup,
        ] {
            app.auto_key(key);
        }
        let after = app.auto_settings();
        assert_eq!(before[0], after[0], "full auto is untouched");
        for (old, new) in before.iter().zip(&after).skip(1) {
            assert_ne!(old, new);
            // Every one is a real key of the default config.
            let defaults: toml::Table = include_str!("../../config.default.toml").parse().unwrap();
            assert_eq!(defaults[old.0][old.1], old.2, "{}", old.1);
        }
        assert!(app.opts.update.parallel && app.sudo_interval().is_none());
        assert!(app.opts.update.restarts_itself(false));
        app.auto_key(AutoKey::FullAuto);
        assert_eq!(app.input_mode(), InputMode::AutoWarning, "still warned");
        app.answer_auto_warning(true);
        assert_eq!(app.input_mode(), InputMode::AutoSettings);
        assert_eq!(app.auto_settings()[0].2, true.into());
        app.auto_key(AutoKey::Close);
        assert_eq!(app.input_mode(), InputMode::Dashboard);
    }

    #[test]
    fn full_auto_turns_on_only_through_its_warning() {
        let mut app = app();
        app.toggle_auto();
        assert!(!app.auto() && app.input_mode() == InputMode::AutoWarning);
        app.answer_auto_warning(false);
        assert!(!app.auto() && app.input_mode() == InputMode::Dashboard);
        app.toggle_auto();
        app.answer_auto_warning(true);
        assert!(app.auto());
        app.toggle_auto();
        assert!(!app.auto(), "off needs no warning");
        app.start_exec(24, 80, ExecKind::Update);
        app.toggle_auto();
        assert!(!app.auto_ask(), "not under a run that started without it");
    }

    #[test]
    fn empty_checks_leave_without_moving_the_selected_source_or_its_preview() {
        let mut scan = scan_with_sources(three_sources());
        scan.sources.insert(
            0,
            Source {
                id: SourceId::gobin(),
                kind: SourceKind::GoBin,
                last_scanned: None,
                ..scan.sources[0].clone()
            },
        );
        scan.updates.push(upd("b", SourceId::pacman()));
        let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
        assert_eq!(app.rows()[0].id, "gobin");
        app.on_next();
        app.focus_right();
        app.on_next();
        assert_eq!(app.updates_scroll(), 1);
        scan.sources[0].last_scanned = Some(Utc::now());
        app.replace_scan_partial(scan.clone());
        assert_eq!(app.selected(), Some(0));
        assert_eq!(app.dash_source().unwrap().id, SourceId::pacman());
        assert_eq!(app.updates_scroll(), 1);
        app.replace_scan(scan);
        assert_eq!(app.updates_scroll(), 1);
        assert_eq!(app.rows().len(), 2);
        app.focus_left();
        app.on_next();
        assert_eq!(app.dash_source().unwrap().id, SourceId::flatpak());
        app.on_prev();
        app.open_packages();
        assert_eq!(app.pkg_source(), Some(&SourceId::pacman()));
        assert!(
            app.update_plan()
                .steps
                .iter()
                .all(|s| s.source_id != SourceId::gobin())
        );
    }

    #[test]
    fn a_report_only_source_has_no_tick_to_turn_off() {
        let mut scan = scan_with_sources(three_sources());
        scan.sources[0].id = SourceId::fwupd();
        scan.sources[0].kind = SourceKind::Fwupd;
        scan.packages.push(pkg("firmware", SourceId::fwupd()));
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        assert_eq!(app.rows()[0].id, "fwupd");
        assert_eq!(app.rows()[0].enabled, None);
        app.toggle_selected();
        assert_eq!(app.flash(), Some("fwupd: report-only"));
        assert!(app.is_enabled(&SourceId::fwupd()), "nothing was toggled");
    }

    #[test]
    fn empty_available_sources_have_neither_a_row_nor_a_command() {
        let mut scan = scan_with_sources(three_sources());
        scan.packages.clear();
        scan.updates.clear();
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.on_next();
        app.on_prev();
        assert!(app.rows().is_empty() && app.dash_source().is_none());
        assert!(app.update_plan().is_empty());
        assert_eq!(app.scan().sources.len(), 3);
    }

    #[test]
    fn new_selects_first_row_when_non_empty() {
        assert_eq!(app().selected(), Some(0));
        assert_eq!(app().screen(), Screen::Dashboard);
    }

    #[test]
    fn rows_derive_counts_and_availability_per_source() {
        let rows = app().rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id, "pacman");
        assert_eq!(rows[0].installed, Some(2));
        assert_eq!(rows[0].updates, Some(1));
        assert!(rows[2].id == "aur" && !rows[2].available);
    }

    #[test]
    fn dashboard_navigation_clamps() {
        let mut app = app();
        app.on_next();
        assert_eq!(app.selected(), Some(1));
        app.on_next();
        app.on_next();
        assert_eq!(app.selected(), Some(2)); // clamped at last
        app.on_prev();
        assert_eq!(app.selected(), Some(1));
    }

    // --- dashboard update toggles ---
    #[test]
    fn source_rows_carry_the_toggle_state() {
        // Every source with an update path toggles, clean or not — its tool
        // checks for itself. aur is unavailable → nothing to toggle (None).
        let rows = app().rows();
        assert_eq!(rows[0].enabled, Some(true));
        assert_eq!(rows[1].enabled, Some(true));
        assert_eq!(rows[2].enabled, None);
    }

    #[test]
    fn toggles_default_on_and_plan_includes_pacman() {
        let app = app();
        assert!(app.is_enabled(&SourceId::pacman()));
        let plan = app.update_plan();
        // The same full upgrade the CLI runs: clean sources are included.
        assert_eq!(plan.source_count(), 2);
        assert_eq!(plan.steps[0].source_id, SourceId::pacman());
    }

    #[test]
    fn toggling_the_selected_source_removes_it_from_the_plan() {
        let mut app = app();
        // Dashboard cursor row 0 = pacman (the source with updates).
        app.toggle_selected();
        assert!(!app.is_enabled(&SourceId::pacman()));
        let plan = app.update_plan();
        assert!(plan.steps.iter().all(|s| s.source_id != SourceId::pacman()));
        app.toggle_selected();
        assert!(app.is_enabled(&SourceId::pacman()));
        assert_eq!(app.update_plan().source_count(), 2);
    }

    #[test]
    fn toggling_an_unavailable_source_flashes_instead() {
        let mut app = app();
        app.on_next();
        app.on_next(); // row 2 = aur, unavailable
        app.toggle_selected();
        assert!(app.is_enabled(&SourceId::aur()), "toggle must not flip");
        let flash = app.flash().expect("explanatory flash");
        assert!(flash.contains("aur has no update path"), "{flash}");
    }

    #[test]
    fn updates_for_filters_by_source() {
        let app = app();
        assert_eq!(app.updates_for(&SourceId::pacman()).len(), 1);
        assert_eq!(app.updates_for(&SourceId::flatpak()).len(), 0);
    }

    #[test]
    fn the_spinner_follows_the_clock_not_the_redraw_rate() {
        // Redraws run at 30ms while scanning; the spinner must not turn into
        // a blur because of it, so its frame comes from elapsed time.
        let mut app = app();
        app.tick();
        let first = app.spinner();
        app.tick();
        assert_eq!(
            app.spinner(),
            first,
            "two redraws, same instant, same frame"
        );

        let frames = app.theme.glyphs.spinner.len();
        app.set_started(std::time::Instant::now() - std::time::Duration::from_millis(120));
        app.tick();
        assert_ne!(
            app.spinner(),
            first,
            "a frame's worth of time did advance it"
        );
        app.set_started(
            std::time::Instant::now() - std::time::Duration::from_millis(120 * frames as u64),
        );
        app.tick();
        assert_eq!(app.spinner(), first, "did not wrap around");
    }

    #[test]
    fn scanning_flag_sets_and_is_cleared_by_a_fresh_scan() {
        let mut app = app();
        assert!(!app.is_scanning());
        app.set_scanning(true);
        assert!(app.is_scanning());
        app.replace_scan(scan_with_sources(three_sources()));
        assert!(!app.is_scanning());
    }

    #[test]
    fn a_released_lock_takes_its_own_flash_with_it_and_no_other() {
        use crate::analyzer::dblock::DbLock;
        let mut app = app();
        let held = DbLock::Held {
            pid: 4242,
            name: "pacman".into(),
            confidence: crate::model::Confidence::Inferred,
        };
        app.set_db_lock(held.clone());
        app.set_flash(held.explain(app.privilege_tool()).unwrap_or_default());
        app.set_db_lock(DbLock::Free);
        assert_eq!(app.flash(), None, "\"wait for it\" outlived the lock");

        app.set_db_lock(held);
        app.set_flash("scan failed: boom");
        app.set_db_lock(DbLock::Free);
        assert_eq!(app.flash(), Some("scan failed: boom"));
    }

    #[test]
    fn flash_sets_and_clears() {
        let mut app = app();
        assert!(app.flash().is_none());
        app.set_flash("hello");
        assert_eq!(app.flash(), Some("hello"));
        app.clear_flash();
        assert!(app.flash().is_none());
    }

    // --- post-update handoff ---
    fn sample_report() -> ExecutionReport {
        use crate::executor::{StepReport, StepStatus};
        ExecutionReport {
            steps: vec![StepReport {
                label: "flatpak".to_string(),
                source_id: SourceId::flatpak(),
                targets: 1,
                status: StepStatus::Succeeded,
            }],
            log_path: std::path::PathBuf::from("/tmp/x.log"),
        }
    }

    #[test]
    fn input_mode_tracks_the_screen() {
        let mut app = app();
        assert_eq!(app.input_mode(), InputMode::Dashboard);
        app.open_packages();
        assert_eq!(app.input_mode(), InputMode::Packages);
        app.back_packages(); // closes the pane
        app.back_packages();
        assert_eq!(app.input_mode(), InputMode::Dashboard);
    }

    #[test]
    fn a_hidden_console_hands_the_keys_back_and_says_it_is_running() {
        let mut app = app();
        app.start_exec(24, 80, ExecKind::Update);
        assert_eq!(app.input_mode(), InputMode::Exec);
        app.hide_exec();
        assert!(app.exec_hidden());
        assert_eq!(app.input_mode(), InputMode::Dashboard);
        app.show_exec();
        assert_eq!(app.input_mode(), InputMode::Exec);
    }

    #[test]
    fn finish_update_lands_on_the_dashboard_and_keeps_the_outcome() {
        let mut app = app();
        app.finish_update(&sample_report(), &Default::default());
        assert_eq!(app.screen(), Screen::Dashboard);
        assert_eq!(app.last_run(), Some(("1 ok".to_string(), false)));
        // Unlike a flash, a key press does not clear it.
        app.clear_flash();
        assert!(app.last_run().is_some());
    }

    #[test]
    fn review_waits_for_the_final_scan_and_respects_navigation() {
        for moved in [false, true] {
            let mut a = app();
            a.finish_update(&sample_report(), &Default::default());
            a.set_scanning(true);
            a.review_after_scan();
            assert_eq!(a.screen(), Screen::Dashboard);
            if moved {
                a.note_activity();
                a.open_packages();
            }
            a.replace_scan(cleanup_scan());
            a.review_after_scan();
            assert_eq!(a.review_later, moved);
            assert_eq!(
                a.screen(),
                if moved {
                    Screen::Packages
                } else {
                    Screen::Cleanup
                }
            );
        }
    }

    #[test]
    fn post_hook_failure_keeps_review_and_error() {
        let mut a = app();
        let mut report = sample_report();
        report.steps.push(crate::executor::StepReport {
            label: "post action".into(),
            source_id: SourceId("post-hook".into()),
            targets: 0,
            status: crate::executor::StepStatus::Failed {
                detail: "exit 1".into(),
            },
        });
        a.finish_update(&report, &Default::default());
        a.replace_scan(cleanup_scan());
        a.review_after_scan();
        assert_eq!(a.screen(), Screen::Cleanup);
        assert!(a.last_run().unwrap().0.contains("post action"));
    }

    #[test]
    fn hidden_completion_preserves_a_package_filter() {
        let mut a = app();
        a.start_exec(24, 80, ExecKind::Update);
        a.hide_exec();
        a.note_activity();
        a.open_packages();
        a.start_filter();
        a.filter_push('x');
        a.exec_finish(sample_report());
        let report = a.take_exec_report().unwrap();
        a.finish_update(&report, &Default::default());
        a.replace_scan(cleanup_scan());
        a.review_after_scan();
        assert!(a.review_later);
        assert_eq!(a.input_mode(), InputMode::PackageFilter);
        assert_eq!(a.pkg_filter(), "x");
    }

    #[test]
    fn empty_failed_or_cancelled_runs_do_not_open_cleanup() {
        let mut a = app();
        a.finish_update(&sample_report(), &Default::default());
        a.replace_scan(ScanResult::empty());
        a.review_after_scan();
        assert_eq!(a.screen(), Screen::Dashboard);
        for status in [
            crate::executor::StepStatus::Failed {
                detail: "exit 1".into(),
            },
            crate::executor::StepStatus::Skipped {
                reason: "cancelled".into(),
            },
        ] {
            let mut report = sample_report();
            report.steps[0].status = status;
            a.finish_update(&report, &Default::default());
            a.replace_scan(cleanup_scan());
            a.review_after_scan();
            assert_eq!(a.screen(), Screen::Dashboard);
        }
    }

    #[test]
    fn disabled_review_and_a_new_run_cancel_automatic_navigation() {
        for disabled in [false, true] {
            let mut a = app();
            a.opts.after_update = !disabled;
            a.finish_update(&sample_report(), &Default::default());
            if !disabled {
                a.start_exec(24, 80, ExecKind::Update);
            }
            a.replace_scan(cleanup_scan());
            a.review_after_scan();
            assert_eq!(a.screen(), Screen::Dashboard);
            assert!(!a.review_later);
        }
    }

    #[test]
    fn finish_update_calls_out_failures() {
        use crate::executor::{StepReport, StepStatus};
        let mut app = app();
        let report = ExecutionReport {
            steps: vec![
                StepReport {
                    label: "pacman".to_string(),
                    source_id: SourceId::pacman(),
                    targets: 3,
                    status: StepStatus::Failed {
                        detail: "exit 1".to_string(),
                    },
                },
                StepReport {
                    label: "flatpak".to_string(),
                    source_id: SourceId::flatpak(),
                    targets: 1,
                    status: StepStatus::Succeeded,
                },
            ],
            log_path: std::path::PathBuf::from("/tmp/x.log"),
        };
        app.finish_update(&report, &Default::default());
        let (outcome, failed) = app.last_run().expect("outcome kept");
        assert!(failed);
        assert!(outcome.contains("pacman failed"), "{outcome}");
        assert!(outcome.contains("L for the log"), "{outcome}");
    }

    #[test]
    fn finish_update_marks_an_ignored_failure_and_stays_calm() {
        use crate::executor::{StepReport, StepStatus};
        let mut app = app();
        let report = ExecutionReport {
            steps: vec![StepReport {
                label: "flatpak".to_string(),
                source_id: SourceId::flatpak(),
                targets: 0,
                status: StepStatus::Failed {
                    detail: "exit 1".to_string(),
                },
            }],
            log_path: std::path::PathBuf::from("/tmp/x.log"),
        };
        let update = crate::config::schema::Update {
            ignore_failures: vec!["flatpak".to_string()],
            ..Default::default()
        };
        app.finish_update(&report, &update);
        let (outcome, failed) = app.last_run().expect("outcome kept");
        assert!(!failed, "an ignored failure must not turn the outcome red");
        assert!(outcome.contains("flatpak (ignored) failed"), "{outcome}");
    }

    #[test]
    fn finish_update_marks_a_no_tool_skip_red_even_when_nothing_ran() {
        let mut app = app();
        let mut report = sample_report();
        report.steps[0].label = "pacman".to_string();
        report.steps[0].status = crate::executor::StepStatus::Skipped {
            reason: crate::executor::NO_PRIVILEGE_TOOL.to_string(),
        };
        app.finish_update(&report, &Default::default());
        let (text, red) = app.last_run().expect("outcome kept");
        assert!(red);
        assert!(text.contains("pacman could not run"), "{text}");
        report.steps.push(crate::executor::StepReport {
            source_id: SourceId::flatpak(),
            label: "flatpak".to_string(),
            targets: 0,
            status: crate::executor::StepStatus::Succeeded,
        });
        app.finish_update(&report, &Default::default());
        assert!(app.last_run().expect("outcome kept").1);
    }

    fn failed_on(ids: &[SourceId]) -> ExecutionReport {
        use crate::executor::{StepReport, StepStatus};
        let step = |id: &SourceId, failed: bool| StepReport {
            label: id.0.clone(),
            source_id: id.clone(),
            targets: 0,
            status: match failed {
                true => StepStatus::Failed {
                    detail: "exit 1".to_string(),
                },
                false => StepStatus::Succeeded,
            },
        };
        ExecutionReport {
            steps: [SourceId::pacman(), SourceId::flatpak()]
                .iter()
                .map(|id| step(id, ids.contains(id)))
                .collect(),
            log_path: std::path::PathBuf::from("/tmp/x.log"),
        }
    }

    #[test]
    fn a_failed_source_narrows_the_plan_to_itself() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        assert!(app.is_enabled(&SourceId::flatpak()));
        assert!(!app.is_enabled(&SourceId::pacman()), "pacman ran fine");
        let (outcome, _) = app.last_run().expect("outcome kept");
        assert!(outcome.contains("u retries flatpak"), "{outcome}");
        let plan = app.update_plan();
        assert!(
            plan.steps
                .iter()
                .all(|s| s.source_id == SourceId::flatpak())
        );
        assert!(!plan.is_empty());
    }

    #[test]
    fn full_auto_shows_the_restart_step_in_its_plan() {
        let mut app = app();
        let after_pacman = |app: &App| {
            let steps = app.update_plan().steps;
            let last = steps.iter().rposition(|s| s.pacman_db).unwrap();
            steps.get(last + 1).map(|s| s.label.clone())
        };
        assert_ne!(after_pacman(&app).as_deref(), Some("restart services"));
        app.answer_auto_warning(true);
        assert_eq!(after_pacman(&app).as_deref(), Some("restart services"));
        app.opts.update.restart_services = "never".into();
        assert_ne!(after_pacman(&app).as_deref(), Some("restart services"));
    }

    #[test]
    fn a_source_held_back_behind_pacman_is_retried_with_it() {
        use crate::executor::{StepReport, StepStatus};
        let mut app = app();
        let row = |id: SourceId, status| StepReport {
            label: id.to_string(),
            source_id: id,
            targets: 0,
            status,
        };
        let report = ExecutionReport {
            steps: vec![
                row(
                    SourceId::pacman(),
                    StepStatus::Failed {
                        detail: "exit 1".into(),
                    },
                ),
                row(SourceId::flatpak(), StepStatus::Succeeded),
                row(
                    SourceId::aur(),
                    StepStatus::Skipped {
                        reason: crate::executor::DB_NOT_FINISHED.to_string(),
                    },
                ),
            ],
            log_path: std::path::PathBuf::from("/tmp/x.log"),
        };
        app.finish_update(&report, &Default::default());
        assert!(app.is_enabled(&SourceId::pacman()));
        assert!(
            app.is_enabled(&SourceId::aur()),
            "aur dropped from the retry"
        );
        assert!(!app.is_enabled(&SourceId::flatpak()), "flatpak ran fine");

        // No privilege tool: pacman skipped, not failed — still retried, so
        // the retry is never aur alone.
        let mut report = report;
        report.steps[0].status = StepStatus::Skipped {
            reason: "no privilege tool found (sudo/doas/pkexec)".into(),
        };
        app.finish_update(&report, &Default::default());
        assert!(
            app.is_enabled(&SourceId::pacman()),
            "aur would be retried alone"
        );
        assert!(app.is_enabled(&SourceId::aur()));

        // pacman's status was lost (the status file write failed), so it reads
        // as never reached; aur is still held. The retry must not be aur alone.
        report.steps[0].status = StepStatus::Skipped {
            reason: "cancelled".into(),
        };
        app.finish_update(&report, &Default::default());
        assert!(
            app.is_enabled(&SourceId::pacman()),
            "a lost pacman status left aur to be retried alone"
        );
        assert!(app.is_enabled(&SourceId::aur()));
        assert!(!app.is_enabled(&SourceId::flatpak()));
    }

    #[test]
    fn the_narrowed_plan_survives_the_rescan_after_the_run() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        app.replace_scan(scan_with_sources(three_sources()));
        assert!(!app.is_enabled(&SourceId::pacman()));
        assert!(app.is_enabled(&SourceId::flatpak()));
    }

    #[test]
    fn a_clean_run_gives_the_whole_plan_back_on_rescan() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        app.finish_update(&failed_on(&[]), &Default::default());
        let (outcome, _) = app.last_run().expect("outcome kept");
        assert!(!outcome.contains("retries"), "{outcome}");
        app.replace_scan(scan_with_sources(three_sources()));
        assert!(app.is_enabled(&SourceId::pacman()));
        assert!(app.is_enabled(&SourceId::flatpak()));
    }

    #[test]
    fn an_ignored_failure_is_not_offered_for_retry() {
        let mut app = app();
        let update = crate::config::schema::Update {
            ignore_failures: vec!["flatpak".to_string()],
            ..Default::default()
        };
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &update);
        assert!(app.is_enabled(&SourceId::pacman()), "plan left alone");
        let (outcome, _) = app.last_run().expect("outcome kept");
        assert!(!outcome.contains("retries"), "{outcome}");
    }

    #[test]
    fn a_cancelled_retry_keeps_the_narrowed_plan() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        let cancelled = ExecutionReport {
            steps: Vec::new(),
            log_path: std::path::PathBuf::from("/tmp/x.log"),
        };
        app.finish_update(&cancelled, &Default::default());
        assert!(
            !app.is_enabled(&SourceId::pacman()),
            "cancel turned pacman on"
        );
        assert!(app.is_enabled(&SourceId::flatpak()));
        let (outcome, _) = app.last_run().expect("outcome kept");
        assert_eq!(outcome, "cancelled — nothing ran");
    }

    #[test]
    fn a_running_scan_drops_the_retry_offer() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        app.replace_scan_partial(scan_with_sources(three_sources()));
        let (outcome, _) = app.last_run().expect("outcome kept");
        assert!(
            !outcome.contains("retries"),
            "u waits for the scan: {outcome}"
        );
    }

    #[test]
    fn a_hidden_run_drops_the_retry_offer() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        app.start_exec(24, 80, ExecKind::Update);
        app.hide_exec();
        let (outcome, _) = app.last_run().expect("outcome kept");
        assert!(
            !outcome.contains("retries"),
            "u shows the console now: {outcome}"
        );
    }

    #[test]
    fn a_toggle_drops_the_retry_offer() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        app.toggle_selected(); // row 0 = pacman back on
        assert!(app.is_enabled(&SourceId::pacman()));
        let (outcome, failed) = app.last_run().expect("outcome kept");
        assert!(failed);
        assert!(
            !outcome.contains("retries"),
            "u no longer runs just flatpak: {outcome}"
        );
        assert!(outcome.ends_with(LOG_HINT), "{outcome}");
    }

    #[test]
    fn a_source_gone_from_the_plan_drops_the_retry_offer() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        let mut sources = three_sources();
        sources.retain(|s| s.id != SourceId::flatpak());
        app.replace_scan(scan_with_sources(sources));
        let (outcome, _) = app.last_run().expect("outcome kept");
        assert!(!outcome.contains("retries"), "{outcome}");
    }

    #[test]
    fn a_partial_scan_after_the_run_keeps_a_space_choice() {
        let mut app = app();
        app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
        app.toggle_selected(); // pacman on
        app.dash_selected = Some(1);
        app.toggle_selected(); // flatpak off
        app.replace_scan_partial(scan_with_sources(three_sources()));
        assert!(app.is_enabled(&SourceId::pacman()), "lane undid space");
        assert!(!app.is_enabled(&SourceId::flatpak()), "lane undid space");
    }

    #[test]
    fn two_failed_steps_of_one_source_retry_it_once() {
        use crate::executor::{StepReport, StepStatus};
        let mut app = app();
        let step = |label: &str| StepReport {
            label: label.to_string(),
            source_id: SourceId::flatpak(),
            targets: 0,
            status: StepStatus::Failed {
                detail: "exit 1".to_string(),
            },
        };
        let report = ExecutionReport {
            steps: vec![step("flatpak · user"), step("flatpak · system")],
            log_path: std::path::PathBuf::from("/tmp/x.log"),
        };
        app.finish_update(&report, &Default::default());
        let (outcome, _) = app.last_run().expect("outcome kept");
        assert!(outcome.contains("u retries flatpak · L"), "{outcome}");
    }

    // --- package list ---
    #[test]
    fn enter_on_a_dashboard_row_opens_that_sources_packages() {
        let mut app = app();
        app.on_next(); // select flatpak
        app.open_packages();
        assert_eq!(app.screen(), Screen::Packages);
        assert_eq!(app.input_mode(), InputMode::Packages);
        assert_eq!(app.pkg_source(), Some(&SourceId::flatpak()));
        let names: Vec<&str> = app
            .visible_packages()
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["org.x.App"]);
    }

    #[test]
    fn pane_resize_is_bounded_in_both_directions() {
        let mut app = app();
        assert_eq!(app.pane_bias(), 0);
        app.resize_pane(2);
        assert_eq!(app.pane_bias(), 2);
        for _ in 0..60 {
            app.resize_pane(2);
        }
        assert_eq!(app.pane_bias(), 60, "clamped wide");
        for _ in 0..80 {
            app.resize_pane(-2);
        }
        assert_eq!(app.pane_bias(), -30, "clamped narrow");
    }

    #[test]
    fn expanded_why_returns_to_the_permanent_package_pane() {
        let mut app = app();
        app.open_packages();
        assert_eq!(app.pkg_sort(), PkgSort::Size, "size is the default sort");
        app.toggle_why();
        assert_eq!(app.input_mode(), InputMode::Why);
        app.back_packages();
        assert_eq!(app.input_mode(), InputMode::Packages);
        app.back_packages();
        assert_eq!(app.screen(), Screen::Dashboard);
    }

    #[test]
    fn pkg_source_is_flatpak_only_for_flatpak_sources() {
        let mut native = app();
        assert!(!native.pkg_source_is_flatpak()); // nothing open
        native.open_packages(); // pacman
        assert!(!native.pkg_source_is_flatpak());

        let mut flat = app();
        flat.on_next(); // flatpak
        flat.open_packages();
        assert!(flat.pkg_source_is_flatpak());
    }

    #[test]
    fn visible_packages_sort_by_name_and_cursor_clamps() {
        let mut app = app();
        app.open_packages(); // pacman: a, b
        let names: Vec<&str> = app
            .visible_packages()
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["a", "b"]);
        app.pkg_move(1);
        assert_eq!(app.pkg_cursor(), 1);
        app.pkg_move(5);
        assert_eq!(app.pkg_cursor(), 1); // clamped
        app.pkg_move(-10);
        assert_eq!(app.pkg_cursor(), 0);
        assert_eq!(app.pkg_total(), 2);
    }

    // --- overlap screen ---
    fn overlap_scan() -> ScanResult {
        let mut s = scan_with_sources(three_sources());
        let mut ff_native = pkg("firefox", SourceId::pacman());
        ff_native.install_reason = InstallReason::Explicit;
        let mut ff_flat = pkg("org.mozilla.firefox", SourceId::flatpak());
        ff_flat.description = Some("Firefox".to_string());
        let mut gimp_native = pkg("gimp", SourceId::pacman());
        gimp_native.install_reason = InstallReason::Explicit;
        let mut gimp_flat = pkg("org.gimp.GIMP", SourceId::flatpak());
        gimp_flat.description = Some("GIMP".to_string());
        s.packages = vec![ff_native, ff_flat, gimp_native, gimp_flat];
        s
    }

    #[test]
    fn overlaps_recompute_per_scan_and_drive_the_screen() {
        let mut app = App::new(
            scan_with_sources(three_sources()),
            Theme::none(),
            AppOptions::test(),
        );
        assert_eq!(app.overlap_count(), 0);
        app.replace_scan(overlap_scan());
        assert_eq!(app.overlap_count(), 2);

        app.open_overlaps();
        assert_eq!(app.screen(), Screen::Overlaps);
        assert_eq!(app.input_mode(), InputMode::Overlaps);
        // Sorted by display name: Firefox, GIMP.
        assert_eq!(app.selected_overlap().unwrap().display_name, "Firefox");
        app.on_next();
        assert_eq!(app.selected_overlap().unwrap().display_name, "GIMP");
        app.on_next(); // clamped
        assert_eq!(app.overlap_cursor(), 1);
        app.on_prev();
        app.on_prev(); // clamped at 0
        assert_eq!(app.overlap_cursor(), 0);
        app.close_overlaps();
        assert_eq!(app.screen(), Screen::Dashboard);
    }

    #[test]
    fn migrate_pane_toggles_flips_and_unwinds() {
        let mut scan = overlap_scan();
        scan.profile_dir_sizes
            .insert("~/.mozilla".to_string(), 1_000);
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.open_overlaps();
        assert!(!app.is_migrate_open());

        // Enter (ToggleWhy on this screen) opens the report.
        app.toggle_why();
        assert!(app.is_migrate_open());
        let report = app.migration_report().expect("report");
        // firefox is explicit native + unknown flatpak → primary native.
        assert_eq!(report.direction, Direction::ToNative);
        assert_eq!(report.mappings.len(), 1);

        // d flips; moving the cursor clears the override but keeps the pane.
        app.flip_migrate_direction();
        assert_eq!(
            app.migration_report().expect("report").direction,
            Direction::ToFlatpak
        );
        app.on_next();
        assert!(app.is_migrate_open());
        app.on_prev();
        assert_eq!(
            app.migration_report().expect("report").direction,
            Direction::ToNative,
            "cursor movement must clear the direction override"
        );

        // Esc unwinds the pane first, then the screen.
        app.close_overlaps();
        assert!(!app.is_migrate_open());
        assert_eq!(app.screen(), Screen::Overlaps);
        app.close_overlaps();
        assert_eq!(app.screen(), Screen::Dashboard);
    }

    // --- migration execution ---
    fn failed_report() -> ExecutionReport {
        use crate::executor::{StepReport, StepStatus};
        ExecutionReport {
            steps: vec![StepReport {
                label: "flatpak".to_string(),
                source_id: SourceId::flatpak(),
                targets: 1,
                status: StepStatus::Failed {
                    detail: "exit 1".to_string(),
                },
            }],
            log_path: std::path::PathBuf::from("/tmp/x.log"),
        }
    }

    fn staged() -> StagedRemoval {
        StagedRemoval {
            plan: crate::model::ActionPlan { steps: Vec::new() },
            backup: Some("/b/firefox/1".to_string()),
        }
    }

    #[test]
    fn successful_migration_arms_removal_on_the_overlap_screen() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.toggle_why();
        app.stage_removal(Some(staged()));
        assert!(!app.is_removal_armed(), "staged is not armed yet");
        app.start_exec(10, 40, ExecKind::Migrate);
        assert_eq!(app.exec_kind(), ExecKind::Migrate);

        app.finish_migration(&sample_report());
        assert_eq!(app.screen(), Screen::Overlaps, "stays for the verify step");
        assert!(app.is_removal_armed());
        assert!(app.armed_removal().is_some());
        assert!(
            app.flash().unwrap().contains("R removes the source"),
            "{:?}",
            app.flash()
        );
    }

    #[test]
    fn failed_migration_never_arms_removal() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.stage_removal(Some(staged()));
        app.finish_migration(&failed_report());
        assert!(!app.is_removal_armed());
        assert!(app.armed_removal().is_none());
        assert!(
            app.flash().unwrap().contains("source data untouched"),
            "{:?}",
            app.flash()
        );
    }

    #[test]
    fn cancelled_migration_never_arms_removal() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.stage_removal(Some(staged()));
        let mut report = sample_report();
        report.steps[0].status = crate::executor::StepStatus::Skipped {
            reason: "cancelled".into(),
        };
        app.finish_migration(&report);
        assert!(!app.is_removal_armed());
    }

    #[test]
    fn esc_and_cursor_moves_disarm_and_keep_the_source() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.stage_removal(Some(staged()));
        app.finish_migration(&sample_report());
        assert!(app.is_removal_armed());
        // Esc keeps the source and names the backup.
        app.close_overlaps();
        assert!(!app.is_removal_armed());
        assert_eq!(app.screen(), Screen::Overlaps, "esc only disarms first");
        assert!(
            app.flash().unwrap().contains("backup at /b/firefox/1"),
            "{:?}",
            app.flash()
        );

        // Cursor movement disarms too — the removal was per-candidate.
        app.stage_removal(Some(staged()));
        app.finish_migration(&sample_report());
        app.on_next();
        assert!(!app.is_removal_armed());
    }

    #[test]
    fn finish_removal_reports_and_clears_everything() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.stage_removal(Some(staged()));
        app.finish_migration(&sample_report());
        app.start_exec(10, 40, ExecKind::Removal);
        app.finish_removal(&sample_report());
        assert!(!app.is_removal_armed());
        assert!(app.armed_removal().is_none());
        assert!(
            app.flash().unwrap().contains("migration complete"),
            "{:?}",
            app.flash()
        );

        // A failed removal reports honestly.
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.stage_removal(Some(staged()));
        app.finish_removal(&failed_report());
        assert!(
            app.flash().unwrap().contains("removal FAILED"),
            "{:?}",
            app.flash()
        );
    }

    #[test]
    fn flip_does_nothing_while_the_pane_is_closed() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.flip_migrate_direction();
        assert!(app.migration_report().is_some());
        assert!(!app.is_migrate_open());
        // The default direction is untouched.
        assert_eq!(
            app.migration_report().expect("report").direction,
            Direction::ToNative
        );
    }

    #[test]
    fn overlap_cursor_survives_a_shrinking_rescan() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.on_next(); // cursor 1
        app.replace_scan(scan_with_sources(three_sources())); // 0 overlaps
        assert_eq!(app.overlap_cursor(), 0);
        assert!(app.selected_overlap().is_none());
    }

    // --- cleanup screen ---
    fn cleanup_scan() -> ScanResult {
        let mut s = scan_with_sources(three_sources());
        // orphan1/orphan2: dependency-installed, nothing requires them.
        let mut o1 = pkg("orphan1", SourceId::pacman());
        o1.install_reason = InstallReason::Dependency;
        o1.size_bytes = Some(1_000_000);
        let mut o2 = pkg("orphan2", SourceId::pacman());
        o2.install_reason = InstallReason::Dependency;
        // used dependency + its user.
        let mut used = pkg("useddep", SourceId::pacman());
        used.install_reason = InstallReason::Dependency;
        let mut user = pkg("consumer", SourceId::pacman());
        user.install_reason = InstallReason::Explicit;
        user.depends_on = vec!["useddep".to_string()];
        // one unused runtime with a size, one used by an app.
        let mut spare_rt = pkg("org.kde.Platform", SourceId::flatpak());
        spare_rt.runtime = true;
        spare_rt.size_bytes = Some(457_000_000);
        let mut used_rt = pkg("org.gnome.Platform", SourceId::flatpak());
        used_rt.runtime = true;
        let mut fp_app = pkg("org.x.App", SourceId::flatpak());
        fp_app.depends_on = vec!["org.gnome.Platform".to_string()];
        s.packages = vec![o1, o2, used, user, spare_rt, used_rt, fp_app];
        s
    }

    #[test]
    fn cleanup_screen_lists_orphans_with_cursor_and_why() {
        let mut app = App::new(cleanup_scan(), Theme::none(), AppOptions::test());
        assert_eq!(app.orphan_count(), 2);
        app.open_cleanup();
        assert_eq!(app.screen(), Screen::Cleanup);
        assert_eq!(app.input_mode(), InputMode::Cleanup);
        assert_eq!(app.selected_orphan(), Some("orphan1"));
        app.on_next();
        assert_eq!(app.selected_orphan(), Some("orphan2"));
        app.on_next(); // clamped
        assert_eq!(app.cleanup_cursor(), 1);

        // Enter → why pane for the selection; verdict must be likely safe.
        app.toggle_why();
        assert!(app.is_cleanup_why_open());
        match app.cleanup_why_report().expect("report") {
            crate::analyzer::WhyReport::Found(d) => {
                assert_eq!(d.package, "orphan2");
                assert_eq!(d.verdict, crate::analyzer::Verdict::LikelySafe);
            }
            other => panic!("expected found, got {other:?}"),
        }
        // Esc unwinds the why pane first, then the screen.
        app.back_cleanup();
        assert!(!app.is_cleanup_why_open());
        assert_eq!(app.screen(), Screen::Cleanup);
        app.back_cleanup();
        assert_eq!(app.screen(), Screen::Dashboard);
    }

    #[test]
    fn removal_needs_the_open_why_report_and_a_finished_scan() {
        let mut app = App::new(cleanup_scan(), Theme::none(), AppOptions::test());
        assert!(app.remove_plan().is_err(), "dashboard");
        app.open_cleanup();
        assert!(app.remove_plan().unwrap_err().contains("why"));
        app.toggle_why();
        let plan = app.remove_plan().unwrap();
        assert_eq!(plan.steps[0].command, ["pacman", "-Rns", "orphan1"]);
        app.set_scanning(true);
        assert!(app.remove_plan().unwrap_err().contains("finished scan"));
        app.set_scanning(false);
        app.scan.sources[0].scan_error = Some("boom".into());
        assert!(app.remove_plan().is_err(), "a failed scan can miss a user");
    }

    #[test]
    fn the_package_list_removes_only_from_the_expanded_report() {
        let mut app = App::new(cleanup_scan(), Theme::none(), AppOptions::test());
        app.open_packages();
        let names: Vec<_> = app
            .visible_packages()
            .iter()
            .map(|p| p.name.clone())
            .collect();
        for (i, name) in names.iter().enumerate() {
            app.pkg_cursor = i;
            app.why_scroll = None;
            assert!(app.remove_plan().is_err(), "{name}: the pane is not enough");
            app.toggle_why();
            assert_eq!(app.remove_plan().is_ok(), name != "useddep", "{name}");
        }
    }

    #[test]
    fn cache_keys_work_only_on_the_cleanup_screen_with_something_to_clean() {
        let mut scan = cleanup_scan();
        scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(7);
        scan.cache_sizes.paccache = "paccache -rk3".into();
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.open_storage();
        assert!(
            app.clean_pacman_plan().is_err(),
            "storage shares the key map"
        );
        app.open_cleanup();
        assert!(app.clean_pacman_plan().is_ok());
        app.scan.cache_sizes.aur_cache_bytes = Some(0);
        assert!(app.clean_aur_plan().is_err());
        app.scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(0);
        assert!(app.clean_pacman_plan().is_err());
    }

    #[test]
    fn a_no_to_the_tool_is_not_called_a_failure() {
        let mut app = app();
        app.exec_kind = ExecKind::Remove;
        let mut report = sample_report();
        app.finish_one(&report);
        assert_eq!(app.flash(), Some("removal done"));
        report.steps[0].status = crate::executor::StepStatus::Failed {
            detail: "exit 1".into(),
        };
        app.finish_one(&report);
        let flash = app.flash().unwrap().to_string();
        assert!(flash.starts_with("removal did"), "{flash}");
        // Cancelled at the password: nothing was removed.
        report.steps[0].status = crate::executor::StepStatus::Skipped {
            reason: "cancelled".into(),
        };
        app.finish_one(&report);
        assert_eq!(app.flash(), Some("removal did not run"));
        // Stopped between two commands: the first one did its part.
        let mut done = report.steps[0].clone();
        done.status = crate::executor::StepStatus::Succeeded;
        report.steps.insert(0, done);
        app.finish_one(&report);
        assert_eq!(app.flash(), Some("removal did not finish"));
    }

    #[test]
    fn orphan_ignore_filters_the_cleanup_list() {
        let opts = AppOptions {
            orphan_ignore: vec!["orphan1".to_string()],
            ..AppOptions::test()
        };
        let app = App::new(cleanup_scan(), Theme::none(), opts);
        assert_eq!(app.cleanup_orphans(), ["orphan2"]);
        assert_eq!(app.orphan_count(), 1, "dashboard count matches");
    }

    #[test]
    fn overlap_confidence_floor_filters_the_screen() {
        // suffix match = Inferred; a Confirmed-only floor hides it.
        let mut s = scan_with_sources(three_sources());
        let mut native = pkg("celluloid", SourceId::pacman());
        native.install_reason = InstallReason::Explicit;
        let fp = pkg("io.github.x.celluloid", SourceId::flatpak());
        s.packages = vec![native, fp];
        let all = App::new(s.clone(), Theme::none(), AppOptions::test());
        assert_eq!(all.overlap_count(), 1);
        let strict = App::new(
            s,
            Theme::none(),
            AppOptions {
                min_confidence: crate::config::MinConfidence::Confirmed,
                ..AppOptions::test()
            },
        );
        assert_eq!(
            strict.overlap_count(),
            0,
            "inferred match must not clear a confirmed floor"
        );
    }

    #[test]
    fn unused_runtime_summary_counts_and_sizes() {
        let app = App::new(cleanup_scan(), Theme::none(), AppOptions::test());
        // org.kde.Platform unused (457 MB); org.gnome.Platform used by org.x.App.
        assert_eq!(app.unused_runtime_summary(), (1, 457_000_000));
        assert_eq!(app.orphan_size("orphan1"), Some(1_000_000));
        assert_eq!(app.orphan_size("orphan2"), None);
    }

    // --- package-list sort modes ---
    fn sorted_app() -> App {
        // pacman: a (update pending), b explicit, c dependency w/ sizes.
        let mut s = scan_with_sources(three_sources());
        let mut b = pkg("b", SourceId::pacman());
        b.install_reason = InstallReason::Explicit;
        b.size_bytes = Some(10);
        let mut c = pkg("c", SourceId::pacman());
        c.install_reason = InstallReason::Dependency;
        c.size_bytes = Some(99);
        let mut a = pkg("a", SourceId::pacman());
        a.install_reason = InstallReason::Explicit;
        s.packages = vec![a, b, c];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        app
    }

    fn row_names(app: &App) -> Vec<String> {
        app.pkg_rows()
            .iter()
            .map(|r| match r {
                PkgRow::Header(label, n) => format!("[{label} {n}]"),
                PkgRow::Pkg(p) => p.name.clone(),
            })
            .collect()
    }

    #[test]
    fn updates_first_puts_pending_on_top_with_headers() {
        let mut app = sorted_app();
        app.cycle_sort(); // size → updates
        assert_eq!(app.pkg_sort(), PkgSort::UpdatesFirst);
        assert_eq!(
            row_names(&app),
            vec!["[pending updates 1]", "a", "[up to date 2]", "b", "c"]
        );
        // Cursor domain is packages only; row index skips the headers.
        let names: Vec<&str> = app
            .visible_packages()
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["a", "b", "c"]);
        assert_eq!(app.pkg_row_index(&app.pkg_rows()), 1); // cursor 0 = "a", under a header
        assert!(app.pkg_pending("a"));
        assert!(!app.pkg_pending("b"));
    }

    #[test]
    fn updates_first_drops_headers_when_nothing_is_pending() {
        let mut s = scan_with_sources(three_sources());
        s.packages = vec![pkg("a", SourceId::pacman()), pkg("b", SourceId::pacman())];
        s.updates.clear();
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        assert_eq!(row_names(&app), vec!["a", "b"], "headers must vanish");
    }

    #[test]
    fn reason_sort_groups_by_install_reason() {
        let mut app = sorted_app();
        app.cycle_sort(); // size → updates
        app.cycle_sort(); // updates → reason
        assert_eq!(app.pkg_sort(), PkgSort::Reason);
        assert_eq!(
            row_names(&app),
            vec!["[explicit 2]", "a", "b", "[dependencies 1]", "c"]
        );
    }

    #[test]
    fn reason_sort_labels_flatpak_apps_and_runtimes() {
        let mut s = scan_with_sources(three_sources());
        let mut rt = pkg("org.gnome.Platform", SourceId::flatpak());
        rt.runtime = true;
        s.packages = vec![pkg("org.x.App", SourceId::flatpak()), rt];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.on_next(); // flatpak
        app.open_packages();
        app.cycle_sort(); // size → updates
        app.cycle_sort(); // updates → reason
        assert_eq!(
            row_names(&app),
            vec![
                "[apps 1]",
                "org.x.App",
                "[runtimes 1]",
                "org.gnome.Platform"
            ]
        );
    }

    #[test]
    fn size_sort_is_largest_first_and_name_sort_is_plain() {
        let mut app = sorted_app();
        // Size is the default, and a pending update stays on top of it:
        // a is pending, then c (99) > b (10).
        assert_eq!(app.pkg_sort(), PkgSort::Size);
        assert_eq!(
            row_names(&app),
            vec!["[pending updates 1]", "a", "[up to date 2]", "c", "b"]
        );
        app.cycle_sort(); // updates
        app.cycle_sort(); // reason
        app.cycle_sort(); // name
        assert_eq!(app.pkg_sort(), PkgSort::Name);
        assert_eq!(row_names(&app), vec!["a", "b", "c"]);
        app.cycle_sort(); // wraps back to size
        assert_eq!(app.pkg_sort(), PkgSort::Size);
    }

    #[test]
    fn size_sort_drops_the_headers_when_nothing_is_pending() {
        let mut s = scan_with_sources(three_sources());
        let mut big = pkg("big", SourceId::pacman());
        big.size_bytes = Some(99);
        let mut small = pkg("small", SourceId::pacman());
        small.size_bytes = Some(1);
        s.packages = vec![small, big];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        assert_eq!(
            row_names(&app),
            vec!["big", "small"],
            "headers would be noise"
        );
    }

    #[test]
    fn cycle_sort_snaps_the_cursor_home() {
        let mut app = sorted_app();
        app.pkg_move(2);
        assert_eq!(app.pkg_cursor(), 2);
        app.cycle_sort();
        assert_eq!(app.pkg_cursor(), 0);
        assert_eq!(app.pkg_offset(), 0);
    }

    #[test]
    fn filter_overrides_the_sort_without_headers() {
        let mut app = sorted_app();
        app.start_filter();
        app.filter_push('b');
        assert_eq!(row_names(&app), vec!["b"], "no headers while filtering");
    }

    #[test]
    fn scrolloff_counts_header_rows() {
        // 50 packages, one pending → 52 rows under the updates sort. The
        // offset math must run in row space or the cursor drifts by the
        // header count.
        let mut s = scan_with_sources(three_sources());
        s.packages = (0..50)
            .map(|i| pkg(&format!("p{i:02}"), SourceId::pacman()))
            .collect();
        s.updates = vec![upd("p00", SourceId::pacman())];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        app.cycle_sort(); // size → updates: the sort that groups
        app.set_pkg_viewport(10);
        assert_eq!(app.pkg_rows().len(), 52);
        app.pkg_move(20); // cursor pkg 20 → row 22
        assert_eq!(app.pkg_row_index(&app.pkg_rows()), 22);
        // Row 22 must sit 4 rows above the bottom: offset 22-(10-1-4) = 17.
        assert_eq!(app.pkg_offset(), 17);
    }

    // --- scrolloff ---
    #[test]
    fn scrolloff_is_inert_when_everything_fits() {
        assert_eq!(scrolloff(0, 3, 5, 10), 0);
        assert_eq!(scrolloff(7, 3, 5, 10), 0, "stale offset resets");
        assert_eq!(scrolloff(0, 3, 5, 0), 0, "zero viewport");
    }

    #[test]
    fn scrolloff_keeps_a_margin_from_the_bottom_going_down() {
        // 100 rows, 20 visible. Walking down from the top: no scroll until
        // the cursor would come within 4 rows of the bottom edge.
        let mut offset = 0;
        for cursor in 0..=15 {
            offset = scrolloff(offset, cursor, 100, 20);
            assert_eq!(offset, 0, "cursor {cursor} scrolled too early");
        }
        offset = scrolloff(offset, 16, 100, 20);
        assert_eq!(offset, 1, "margin row reached — start scrolling");
        offset = scrolloff(offset, 40, 100, 20);
        assert_eq!(offset, 25, "cursor sits 4 rows above the bottom");
    }

    #[test]
    fn scrolloff_reversing_walks_up_before_scrolling() {
        // Deep in the list, cursor 4 from the bottom (offset 25, cursor 40).
        // Moving up: the view holds still until the cursor is 4 from the top.
        let mut offset = 25;
        for cursor in (30..40).rev() {
            offset = scrolloff(offset, cursor, 100, 20);
            assert_eq!(offset, 25, "cursor {cursor} scrolled too early");
        }
        offset = scrolloff(offset, 28, 100, 20); // 4 from the top → scroll
        assert_eq!(offset, 24);
        offset = scrolloff(offset, 10, 100, 20);
        assert_eq!(offset, 6, "cursor stays 4 rows below the top");
    }

    #[test]
    fn scrolloff_clamps_at_the_list_edges() {
        assert_eq!(scrolloff(0, 99, 100, 20), 80, "end of list");
        assert_eq!(scrolloff(80, 0, 100, 20), 0, "back to the top");
        // Tiny viewport: margin shrinks instead of the bounds crossing.
        assert_eq!(scrolloff(0, 50, 100, 3), 49);
    }

    #[test]
    fn pkg_move_applies_scrolloff_through_the_viewport() {
        let mut s = scan_with_sources(three_sources());
        s.packages = (0..50)
            .map(|i| pkg(&format!("p{i:02}"), SourceId::pacman()))
            .collect();
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        app.set_pkg_viewport(10);
        assert_eq!(app.pkg_offset(), 0);
        app.pkg_move(20);
        // Cursor 20, viewport 10 → cursor 4 rows above the bottom edge.
        assert_eq!(app.pkg_offset(), 15);
        app.pkg_move(-1);
        assert_eq!(app.pkg_offset(), 15, "walks up inside the view first");
        app.pkg_move(-11);
        // Cursor 8 → must sit 4 below the top → offset 4.
        assert_eq!(app.pkg_offset(), 4);
        app.filter_push('p');
        assert_eq!(app.pkg_offset(), 0, "filter snaps the window home");
    }

    #[test]
    fn a_filter_matches_name_then_version_source_description() {
        let mut p = pkg("ripgrep", SourceId::pacman());
        p.version = "14.1.1-1".to_string();
        p.description = Some("A search tool that respects gitignore".to_string());

        // Name is fuzzy, and outranks every other field.
        assert_eq!(pkg_match("rg", &p).map(|(f, _)| f), Some(MatchField::Name));
        assert_eq!(
            pkg_match("ripgrep", &p).map(|(f, _)| f),
            Some(MatchField::Name)
        );
        // The rest want the query to actually appear.
        assert_eq!(
            pkg_match("14.1", &p).map(|(f, _)| f),
            Some(MatchField::Version)
        );
        assert_eq!(
            pkg_match("pacman", &p).map(|(f, _)| f),
            Some(MatchField::Source)
        );
        assert_eq!(
            pkg_match("gitignore", &p).map(|(f, _)| f),
            Some(MatchField::Description)
        );
        assert_eq!(pkg_match("zzz", &p), None);
    }

    #[test]
    fn short_queries_do_not_match_the_shared_fields() {
        let mut p = pkg("zzz", SourceId::pacman());
        p.version = "1".to_string();
        p.description = Some("an ordinary description".to_string());
        // "a" is in "pacman", in the description, and one char of the version:
        // matching on any of those would return the entire list.
        assert_eq!(pkg_match("a", &p), None);
        assert_eq!(pkg_match("pa", &p), None, "two chars is still the source");
        assert_eq!(
            pkg_match("pac", &p).map(|(f, _)| f),
            Some(MatchField::Source)
        );
    }

    #[test]
    fn a_name_hit_sorts_above_a_description_hit() {
        let mut s = scan_with_sources(three_sources());
        let mut by_desc = pkg("aardvark", SourceId::pacman());
        by_desc.description = Some("the best editor around".to_string());
        let by_name = pkg("editor", SourceId::pacman());
        s.packages = vec![by_desc, by_name];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        app.start_filter();
        for c in "editor".chars() {
            app.filter_push(c);
        }
        let names: Vec<&str> = app
            .visible_packages()
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["editor", "aardvark"]);
        assert_eq!(
            app.filter_fields(),
            vec![(MatchField::Name, 1), (MatchField::Description, 1)]
        );
    }

    #[test]
    fn fuzzy_filter_narrows_and_snaps_the_cursor() {
        let mut app = app();
        app.open_packages();
        app.pkg_move(1); // cursor on "b"
        app.start_filter();
        assert_eq!(app.input_mode(), InputMode::PackageFilter);
        app.filter_push('a');
        assert_eq!(app.pkg_cursor(), 0); // snapped to best hit
        let names: Vec<&str> = app
            .visible_packages()
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["a"]);
        app.filter_accept();
        assert_eq!(app.input_mode(), InputMode::Packages);
        assert_eq!(app.pkg_filter(), "a");
    }

    #[test]
    fn filter_cancel_drops_the_query_but_accept_keeps_it() {
        let mut app = app();
        app.open_packages();
        app.start_filter();
        app.filter_push('a');
        app.filter_cancel();
        assert_eq!(app.pkg_filter(), "");
        assert_eq!(app.visible_packages().len(), 2);
    }

    #[test]
    fn esc_unwinds_the_filter_then_the_screen() {
        let mut app = app();
        app.open_packages();
        app.start_filter();
        app.filter_push('a');
        app.filter_accept();
        assert_eq!(app.pkg_filter(), "a");

        app.back_packages(); // 1: clears the filter
        assert_eq!(app.pkg_filter(), "");
        assert_eq!(app.screen(), Screen::Packages);

        app.back_packages(); // 2: back to the dashboard
        assert_eq!(app.screen(), Screen::Dashboard);
    }

    #[test]
    fn why_report_follows_the_cursor() {
        let mut app = app();
        app.open_packages();
        let report = app.why_report().expect("selected row has a report");
        match report {
            crate::analyzer::WhyReport::Found(p) => assert_eq!(p.package, "a"),
            other => panic!("expected pacman report, got {other:?}"),
        }
    }

    /// Two transactions touching one package, in the shape pacman writes.
    const LOG: &str = "\
[2026-05-29T10:00:00+0530] [ALPM] transaction started
[2026-05-29T10:00:01+0530] [ALPM] installed a (1.0-1)
[2026-05-29T10:00:02+0530] [ALPM] transaction completed
[2026-09-03T09:00:00+0530] [ALPM] transaction started
[2026-09-03T09:00:01+0530] [ALPM] upgraded a (1.0-1 -> 2.0-1)
[2026-09-03T09:00:02+0530] [ALPM] transaction completed
";

    #[test]
    fn package_history_summarises_the_seeded_log() {
        let mut app = app();
        app.set_history(LOG);
        assert_eq!(
            app.package_history("a").as_deref(),
            Some("installed 2026-05-29, upgraded once, last 2026-09-03")
        );
    }

    #[test]
    fn package_history_says_nothing_about_a_package_the_log_misses() {
        let mut app = app();
        app.set_history(LOG);
        // Not the same claim as "never installed" — the pane omits the line.
        assert_eq!(app.package_history("b"), None);
    }

    #[test]
    fn package_history_is_empty_without_a_log() {
        // Nothing seeded: no filesystem read, no history, no panic.
        assert_eq!(app().package_history("a"), None);
    }

    /// Two transactions: a mixed one, and an interrupted one below it.
    const SCREEN_LOG: &str = "\
[2026-09-01T18:30:00+0530] [ALPM] transaction started
[2026-09-01T18:30:01+0530] [ALPM] upgraded a (1.0-1 -> 2.0-1)
[2026-09-01T18:30:02+0530] [ALPM] upgraded b (1.0-1 -> 2.0-1)
[2026-09-03T22:01:00+0530] [ALPM] transaction started
[2026-09-03T22:01:01+0530] [ALPM] removed c (1.0-1)
[2026-09-03T22:01:02+0530] [ALPM] installed d (1.0-1)
[2026-09-03T22:01:03+0530] [ALPM] transaction completed
";

    fn history_app() -> App {
        let mut app = app();
        app.set_history(SCREEN_LOG);
        app.open_history();
        app
    }

    #[test]
    fn history_opens_on_the_newest_transaction_with_the_list_focused() {
        let app = history_app();
        assert_eq!(app.screen(), Screen::History);
        assert_eq!(app.input_mode(), InputMode::History);
        assert_eq!(app.history_focus(), HistoryPane::Transactions);
        let run = app.selected_run().expect("a selection");
        assert_eq!(
            crate::analyzer::history::run_started(run)
                .expect("start")
                .format("%Y-%m-%d %H:%M")
                .to_string(),
            "2026-09-03 22:01",
            "newest first"
        );
    }

    #[test]
    fn moving_the_transaction_cursor_changes_the_detail_and_resets_its_scroll() {
        let mut app = history_app();
        app.focus_right();
        app.on_next(); // scroll the package pane
        assert_eq!(app.history_scroll(), 1);
        app.focus_left();
        app.on_next(); // next transaction
        assert_eq!(app.history_cursor(), 1);
        assert_eq!(
            app.history_scroll(),
            0,
            "a new transaction opens at its first row"
        );
        let run = app.selected_run().expect("a selection");
        assert_eq!(crate::analyzer::history::run_summary(run), "2 upgraded");
        assert!(
            run.iter().any(|tx| tx.completed.is_none()),
            "the interrupted run is kept"
        );
    }

    #[test]
    fn the_focused_pane_owns_the_cursor() {
        let mut app = history_app();
        app.focus_right();
        assert_eq!(app.history_focus(), HistoryPane::Packages);
        app.on_next();
        assert_eq!(app.history_cursor(), 0, "the list must not move");
        assert_eq!(app.history_scroll(), 1);
        app.on_prev();
        assert_eq!(app.history_scroll(), 0);
    }

    #[test]
    fn the_package_pane_scroll_stops_at_the_last_row() {
        let mut app = history_app();
        app.focus_right();
        // Selection is the removed+installed transaction: two groups, two
        // events, four rows.
        for _ in 0..50 {
            app.on_next();
        }
        assert_eq!(app.history_scroll(), 3);
    }

    #[test]
    fn a_helper_run_is_one_row_not_one_per_built_package() {
        // What paru actually writes: a transaction per package it builds.
        let mut app = app();
        app.set_history(
            "\
[2026-09-07T20:01:51+0530] [ALPM] transaction started
[2026-09-07T20:01:52+0530] [ALPM] upgraded antigravity (2.11.0-1 -> 2.12.2-1)
[2026-09-07T20:01:52+0530] [ALPM] transaction completed
[2026-09-07T20:02:04+0530] [ALPM] transaction started
[2026-09-07T20:02:05+0530] [ALPM] upgraded pikaur (1.33.3-1 -> 1.34-1)
[2026-09-07T20:02:05+0530] [ALPM] transaction completed
[2026-09-07T20:03:28+0530] [ALPM] transaction started
[2026-09-07T20:03:29+0530] [ALPM] upgraded t3code-bin (0.0.38-1 -> 0.0.39-1)
[2026-09-07T20:03:29+0530] [ALPM] transaction completed
",
        );
        app.open_history();
        assert_eq!(app.history_transactions().len(), 3);
        assert_eq!(app.history_runs().len(), 1, "the user upgraded once");
        let run = app.selected_run().expect("a selection");
        assert_eq!(crate::analyzer::history::run_summary(run), "3 upgraded");
    }

    #[test]
    fn esc_unwinds_the_pane_focus_before_the_screen() {
        let mut app = history_app();
        app.focus_right();
        app.back_history();
        assert_eq!(app.history_focus(), HistoryPane::Transactions);
        assert_eq!(app.screen(), Screen::History);
        app.back_history();
        assert_eq!(app.screen(), Screen::Dashboard);
    }

    #[test]
    fn a_log_with_nothing_in_it_navigates_without_panicking() {
        let mut app = app();
        app.open_history(); // nothing seeded — no log, no rows
        assert!(app.selected_run().is_none());
        app.on_next();
        app.focus_right();
        app.on_next();
        assert_eq!(app.history_cursor(), 0);
        assert_eq!(app.history_scroll(), 0);
    }

    #[test]
    fn exec_and_log_overlays_outrank_the_screen() {
        // Both overlays fire from the dashboard now.
        let mut app = app();
        app.open_log("a\nb\nc".to_string());
        assert_eq!(app.input_mode(), InputMode::LogView);
        app.log_scroll(-5);
        assert_eq!(app.log_view().unwrap().scroll, 2); // clamped to last line
        app.log_scroll(10);
        assert_eq!(app.log_view().unwrap().scroll, 0);
        app.close_log();
        assert_eq!(app.input_mode(), InputMode::Dashboard);

        app.start_exec(10, 40, ExecKind::Update);
        assert_eq!(app.input_mode(), InputMode::Exec);
        assert!(!app.exec_is_done());
        app.exec_feed(b"out\r\n");
        let screen = app.exec().expect("console open").parser.screen();
        assert!(
            screen.contents().contains("out"),
            "vt100 did not take the feed"
        );
        app.exec_finish(sample_report());
        assert!(app.exec_is_done());
        let report = app.take_exec_report().expect("report");
        assert_eq!(report.succeeded(), 1);
        assert!(app.exec().is_none());
        assert_eq!(app.input_mode(), InputMode::Dashboard);
    }

    #[test]
    fn replace_scan_keeps_a_toggle() {
        let mut app = app();
        app.toggle_selected(); // pacman off
        assert!(!app.is_enabled(&SourceId::pacman()));
        app.replace_scan(scan_with_sources(vec![Source {
            id: SourceId::pacman(),
            kind: SourceKind::Pacman,
            available: true,
            last_scanned: None,
            accurate_updates: true,
            scan_error: None,
        }]));
        assert!(!app.is_enabled(&SourceId::pacman())); // space outlives a rescan (#22)
    }

    /// A cached brew index found no update for the rest; the header must not
    /// claim they are current (#17).
    #[test]
    fn cached_index_list_does_not_call_the_rest_up_to_date() {
        let brew = |accurate| Source {
            id: SourceId::brew(),
            kind: SourceKind::Brew,
            available: true,
            last_scanned: Some(Utc::now()),
            accurate_updates: accurate,
            scan_error: None,
        };
        for (accurate, want) in [(false, "no update found"), (true, "up to date")] {
            let mut scan = scan_with_sources(vec![brew(accurate)]);
            scan.packages = vec![pkg("gcc", SourceId::brew()), pkg("xz", SourceId::brew())];
            scan.updates = vec![upd("gcc", SourceId::brew())];
            let mut app = App::new(scan, Theme::none(), AppOptions::test());
            app.dash_selected = Some(0);
            app.open_packages();
            app.pkg_sort = PkgSort::UpdatesFirst;
            let headers: Vec<_> = app
                .pkg_rows()
                .into_iter()
                .filter_map(|r| match r {
                    PkgRow::Header(l, _) => Some(l),
                    PkgRow::Pkg(_) => None,
                })
                .collect();
            assert_eq!(headers, ["pending updates", want]);
        }
    }
    #[test]
    fn finished_scan_invalidates_package_history() {
        let mut a = history_app();
        assert!(!a.history_runs().is_empty());
        a.replace_scan(a.scan().clone());
        assert!(a.history_runs().is_empty());
    }
}
