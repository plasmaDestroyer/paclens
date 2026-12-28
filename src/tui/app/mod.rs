//! Application state for the multi-screen TUI.
//!
//! `App` owns everything the screens draw: the `ScanResult`, the
//! resolved `Theme`, which `Screen` is active, the dashboard cursor + update
//! toggles, and a transient flash message. Rendering borrows `&App` and never
//! mutates; the event loop is the only mutator.

mod cleanup;
mod dashboard;
mod exec_view;
mod history;
mod overlaps;
mod packages;
mod run;
mod scan;
mod settings;

pub use exec_view::*;
use history::load_history;
pub use packages::*;

use std::collections::HashMap;

use crate::tui::dashboard::{Dashboard, Focus};

use crate::tui::input::AutoKey;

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
    pub picker: Option<crate::tui::theme::Picker>,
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
    /// The last check never finished: what is shown is only to look at.
    check_failed: bool,
    /// A finished scan is behind what is on screen, however old.
    whole: bool,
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
    pub(super) search: Option<crate::tui::search::SearchView>,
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
    staged_removal: Option<Result<StagedRemoval, String>>,
    removal_armed: bool,
}

/// The follow-up removal a successful migration stages.
///
/// Which app and which way, never a plan: that is made from the scan at hand
/// when `R` is pressed.
pub struct StagedRemoval {
    pub report: MigrationReport,
    pub candidate: OverlapCandidate,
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

impl App {
    pub fn new(scan: ScanResult, theme: Theme, opts: AppOptions) -> Self {
        let dash_selected = scan.visible_sources().next().map(|_| 0);
        let enabled = default_toggles(&scan);
        let auto = opts.update.auto_answer;
        let graph = DepGraph::build(&scan);
        let (orphans, build_only) = orphans_of(&graph, &scan, &opts.orphan_ignore);
        let overlaps = derive_overlaps(&scan, &opts);
        let usual = scan.check_ms.clone();
        let scan_is_empty = scan.sources.is_empty();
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
            check_failed: false,
            whole: !scan_is_empty,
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
}

/// The orphans, largest first but the build-only ones last, and what those were built for.
fn orphans_of(
    graph: &DepGraph,
    scan: &ScanResult,
    ignore: &[String],
) -> (Vec<String>, std::collections::BTreeMap<String, Vec<String>>) {
    let mut orphans = graph.orphans_ignoring(scan, ignore);
    let build_only = DepGraph::build_only(scan, &orphans);
    let size = |name: &String| {
        let alpm = [SourceId::pacman(), SourceId::aur()];
        let mut packages = scan.packages.iter();
        packages
            .find(|p| &p.name == name && alpm.contains(&p.source_id))
            .and_then(|p| p.size_bytes)
    };
    orphans.sort_by_cached_key(|name| {
        let size = std::cmp::Reverse(size(name));
        (build_only.contains_key(name), size)
    });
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
mod tests;
