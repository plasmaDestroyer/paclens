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

pub struct AppOptions {
    /// [`Config::file_args`], for the paclens a run starts.
    pub config_args: Vec<String>,
    pub after_update: bool,
    pub hold_console: bool,
    pub why_depth: u32,
    pub update: crate::config::schema::Update,
    pub privilege_tool: Option<&'static str>,
    pub overlap_ignore: Vec<String>,
    pub extra_mappings: Vec<ExtraMapping>,
    pub min_confidence: MinConfidence,
    pub orphan_ignore: Vec<String>,
    /// Empty defers to `$DIFFPROG`, then `vimdiff`.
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
            min_confidence: MinConfidence::Unknown,
            orphan_ignore: Vec::new(),
            // Not resolved from this machine's `$DIFFPROG`.
            diff_prog: "vimdiff".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashPane {
    Sources,
    Updates,
    Attention,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Dashboard,
    Packages,
    Overlaps,
    Cleanup,
    Storage,
    History,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryPane {
    Transactions,
    Packages,
}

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
    SearchField,
    LogView,
    Prompt,
    /// Keys pass through to the running command.
    Exec,
    Live(Focus),
    Help,
    Restart,
}

/// Nothing is picked at first: a stale service can be the app this runs beside.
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

/// `y` copies `text`; `top` is the first row shown.
pub struct PromptView {
    pub text: String,
    pub top: u16,
    pub copied: bool,
}

/// `scroll` counts lines up from the end.
pub struct LogView {
    pub lines: Vec<String>,
    pub scroll: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRow {
    pub id: String,
    /// `None` while nothing is known, which is not zero.
    pub installed: Option<usize>,
    pub updates: Option<usize>,
    /// The previous scan's counts, while this source is still out.
    pub stale: bool,
    /// Read from a cached index: drawn `N+`.
    pub floor: bool,
    pub available: bool,
    /// `None`: nothing to toggle.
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
    graph: DepGraph,
    /// Megabytes of log, so parsed once and dropped by a new scan.
    history: std::cell::OnceCell<Vec<crate::analyzer::history::Transaction>>,
    pub(super) opts: AppOptions,
    pub theme: Theme,
    pub picker: Option<crate::tui::theme::Picker>,
    screen: Screen,
    dash_selected: Option<usize>,
    enabled: HashMap<SourceId, bool>,
    /// Cleared on the next key.
    flash: Option<String>,
    /// Probed live: the scan can be an hour older than the lock.
    db_lock: crate::analyzer::dblock::DbLock,
    scanning: bool,
    /// The last check never finished: what is shown is only to look at.
    check_failed: bool,
    /// A finished scan is behind what is on screen, however old.
    whole: bool,
    /// Showing the previous scan's numbers until their lane reports.
    carried: std::collections::HashSet<SourceId>,
    scan_started: Option<std::time::Instant>,
    phases: std::collections::HashMap<SourceId, (crate::scanner::Phase, std::time::Instant)>,
    /// One key press showed it, a second runs it.
    pub armed: Option<ActionPlan>,
    pub review_key: &'static str,
    /// In ms, from the last scan.
    usual: std::collections::BTreeMap<String, u64>,
    pkg_source: Option<SourceId>,
    /// Index into `visible_packages()`, not the rows with headers.
    pkg_cursor: usize,
    pub(super) why_scroll: Option<u16>,
    pub(super) preview_scroll: Option<u16>,
    pub(super) migration_scroll: u16,
    pkg_filter: String,
    filter_active: bool,
    /// Columns given to the package pane by `[` and `]`.
    pane_bias: i16,
    pkg_sort: PkgSort,
    spinner_frame: usize,
    started: std::time::Instant,
    log_view: Option<LogView>,
    pub(super) prompt: Option<PromptView>,
    pub(super) restart: Option<RestartView>,
    /// Kept when the screen is left, so `/` comes back to it.
    pub(super) search: Option<crate::tui::search::SearchView>,
    help: bool,
    /// `auto_ask`: the full auto warning is open.
    auto: bool,
    auto_ask: bool,
    auto_open: bool,
    exec_hidden: bool,
    /// The outcome, and whether it failed.
    last_run: Option<(String, bool)>,
    /// The sources the last run left on because they failed.
    retry: Vec<SourceId>,
    exec: Option<ExecView>,
    dash_focus: DashPane,
    updates_scroll: usize,
    /// Clamped by the loop: only the layout knows how many rows fit.
    pub(super) attention_scroll: usize,
    pkg_offset: usize,
    /// Set by the event loop: rendering never mutates.
    pkg_viewport: usize,
    orphans: Vec<String>,
    /// An orphan to the AUR packages it was needed to build. These come last in `orphans`.
    build_only: std::collections::BTreeMap<String, Vec<String>>,
    cleanup_cursor: usize,
    pub(super) finding: usize,
    pub(super) review_later: bool,
    review_pending: bool,
    /// The finished update left services to restart: its console offers `S`.
    pub restart_ready: bool,
    pub(super) aur_notice: Option<String>,
    pub(super) aur_holds: std::collections::BTreeSet<String>,
    moved_on: bool,
    history_cursor: usize,
    history_focus: HistoryPane,
    history_scroll: usize,
    cleanup_why: bool,
    overlaps: Vec<OverlapCandidate>,
    overlap_cursor: usize,
    /// The migration report is open instead of the comparison.
    overlap_migrate: bool,
    /// `None` is the report's default. Cleared when the cursor moves.
    migrate_direction: Option<Direction>,
    /// Decides where dismissing the console lands.
    exec_kind: ExecKind,
    /// Offered on `R` only after a clean copy the user was told to verify.
    staged_removal: Option<StagedRemoval>,
    removal_armed: bool,
}

/// Holds no plan: that is made from the scan at hand when `R` is pressed.
pub struct StagedRemoval {
    pub report: MigrationReport,
    pub candidate: OverlapCandidate,
    pub backup: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecKind {
    #[default]
    Update,
    Migrate,
    Removal,
    Rebuild,
    /// One package, from its why report.
    Remove,
    Clean,
    Restart,
    Install,
}

impl ExecKind {
    /// Running, and as a noun.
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

    pub fn scan(&self) -> &ScanResult {
        &self.scan
    }
    pub fn screen(&self) -> Screen {
        self.screen
    }
    pub fn input_mode(&self) -> InputMode {
        if self.picker.is_some() {
            return InputMode::Themes;
        }
        self.underlying_mode()
    }

    pub fn underlying_mode(&self) -> InputMode {
        // Overlays cover any screen, so they come first.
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

    /// From elapsed time, not ticks: the redraw rate varies.
    pub fn tick(&mut self) {
        self.spinner_frame = self.started.elapsed().as_millis() as usize / 120;
    }
    pub fn spinner(&self) -> &'static str {
        let frames = self.theme.glyphs.spinner;
        frames[self.spinner_frame % frames.len()]
    }
}

/// Largest first but build-only ones last, and what those were built for.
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
