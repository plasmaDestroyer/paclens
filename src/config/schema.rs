//! Configuration schema. Mirrors `config.default.toml`.
//!
//! Enum-like fields (`log_level`, `color_theme`, `min_confidence`, `layout`,
//! `motif`) are stored as strings so an invalid value never fails
//! deserialization; they are validated through typed accessors that fall back to the default. Call
//! [`Config::validation_warnings`] to surface invalid values to the user.

use crate::model::SourceId;
use serde::Deserialize;
use tracing::level_filters::LevelFilter;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub sources: Sources,
    pub scan: Scan,
    pub why: Why,
    pub overlap: Overlap,
    pub cleanup: Cleanup,
    pub update: Update,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct General {
    pub cache_ttl: u64,
    /// Which AUR helper to drive. Empty means autodetect, walking `PATH` in
    /// the order paru → yay → pikaur and taking the first hit. A name pins it.
    ///
    /// Empty-means-autodetect rather than recording the detected helper on
    /// first run, because a persisted value goes stale: install paru later and
    /// paclens would keep using the yay it wrote down months ago, for no
    /// reason visible from the outside.
    pub aur_helper: String,
    /// The tool privileged steps run under. Empty means the first of
    /// [`CANDIDATES`](crate::executor::sudo::CANDIDATES) on `PATH`.
    pub privilege_command: String,
    pub notifications: Notifications,
    pub log_keep_count: u32,
    pub log_level: String,
    pub color_theme: String,
    /// Presentation of the TUI (#39). See [`Look`].
    pub look: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Sources {
    pub pacman: bool,
    pub flatpak: bool,
    pub aur: bool,
    pub cargo: bool,
    pub rustup: bool,
    pub brew: bool,
    pub uv: bool,
    pub pipx: bool,
    pub gobin: bool,
    pub npm: bool,
    pub fwupd: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Scan {
    pub flatpak_include_system: bool,
    pub flatpak_include_user: bool,
    pub provider_timeout_secs: u64,
    /// Pass `--devel` to paru's update check: compare VCS (-git) packages
    /// against the upstream HEAD instead of the version string. Slower.
    pub aur_devel: bool,
    /// Look for processes running against files an upgrade replaced (#4).
    /// Reads `/proc/<pid>/maps` for every process this user can see, which is
    /// the most expensive thing a scan does.
    pub stale_services: bool,
    /// Fetch the Arch news feed and show posts that name an installed package
    /// (#1). One curl to archlinux.org.
    pub arch_news: bool,
    /// Compare the first `core` mirror's `lastsync` with the master's
    /// `lastupdate` (#6): two small curls, alongside the news.
    pub mirror_check: bool,
}

/// The update run itself (#24).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Update {
    /// Start with full auto on (#27): routine prompts are answered. Off by
    /// default; the dashboard's `a` turns it on for one session, and
    /// `update --auto` for one run.
    pub auto_answer: bool,
    /// Run the sources that ask nothing beside pacman and the AUR helper.
    pub parallel: bool,
    pub hold_console: bool,
    pub pre_commands: Vec<String>,
    pub post_commands: Vec<String>,
    /// Authenticate once at the start of a privileged run and keep the sudo
    /// timestamp warm until it ends, so a long AUR build does not strand the
    /// run on a second prompt. Off by default: while it runs, anything
    /// running as you can use sudo without being asked.
    pub sudo_loop: bool,
    /// How often to refresh, in seconds. Comfortably under sudo's 5-minute
    /// default `timestamp_timeout`.
    pub sudo_loop_interval: u64,
    /// How `paclens pacman` lays out its live view (#81). See [`Layout`].
    pub layout: String,
    /// Decoration on top of the layout (#81). See [`Motif`].
    pub motif: String,
    /// Sources whose failed step is still shown, marked ignored, but does not
    /// fail the run (#23). Never pacman: see [`Update::ignores`].
    pub ignore_failures: Vec<String>,
    /// What an update does about services still running replaced files. See
    /// [`RestartServices`].
    pub restart_services: String,
    /// One desktop notification when an update makes a reboot due.
    pub notify_reboot: bool,
}

impl Update {
    /// Validated layout, falling back to the default on an invalid value.
    pub fn layout(&self) -> Layout {
        Layout::parse(&self.layout).unwrap_or_default()
    }

    /// Validated `restart_services`, falling back to the default.
    pub fn restart_services(&self) -> RestartServices {
        RestartServices::parse(&self.restart_services).unwrap_or_default()
    }

    /// Does a run restart the quiet helpers itself, as its last step?
    pub fn restarts_itself(&self, full_auto: bool) -> bool {
        match self.restart_services() {
            RestartServices::Auto => true,
            RestartServices::Ask => full_auto,
            RestartServices::Never => false,
        }
    }

    /// Validated motif, falling back to the default on an invalid value.
    pub fn motif(&self) -> Motif {
        Motif::parse(&self.motif).unwrap_or_default()
    }

    /// Whether a failed step of `source` leaves the run's outcome alone. Never
    /// for pacman: a failed `-Syu` can leave the sync db newer than the
    /// installed packages, and a run that exits 0 over that hides it (design
    /// §13, 2026-11-21).
    pub fn ignores(&self, source: &SourceId) -> bool {
        match source.as_str() {
            "pacman" | "pre-hook" => false,
            "post-hook" => true,
            _ => self.ignore_failures.contains(&source.0),
        }
    }

    /// The settings a removal or a rebuild runs with: the sudo loop, never the
    /// ignore list — a failed removal is a failed removal (#23) — and one
    /// step at a time.
    pub fn for_removal(&self) -> Self {
        Self {
            ignore_failures: Vec::new(),
            parallel: false,
            ..self.clone()
        }
    }

    /// How often to refresh the sudo timestamp during a run, or `None` when
    /// the loop is off (the default). Never faster than every 30s.
    pub fn loop_interval(&self) -> Option<std::time::Duration> {
        self.sudo_loop
            .then(|| std::time::Duration::from_secs(self.sudo_loop_interval.max(30)))
    }
}

impl Default for Update {
    fn default() -> Self {
        Self {
            auto_answer: false,
            parallel: false,
            hold_console: false,
            pre_commands: Vec::new(),
            post_commands: Vec::new(),
            sudo_loop: false,
            sudo_loop_interval: 240,
            layout: "lands".to_string(),
            motif: "subtle".to_string(),
            ignore_failures: Vec::new(),
            restart_services: "ask".to_string(),
            notify_reboot: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Why {
    pub show_transitive: bool,
    pub max_depth: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Overlap {
    pub ignore: Vec<String>,
    pub min_confidence: String,
    pub extra_mappings: Vec<ExtraMapping>,
}

/// A user-supplied overlap mapping, merged into the bundled map.
#[derive(Debug, Clone, Deserialize)]
pub struct ExtraMapping {
    pub flatpak_id: String,
    pub pacman_name: String,
    #[serde(default)]
    pub alt_names: Vec<String>,
    /// Native profile directories (`~/`-relative) for the migration
    /// advisory, e.g. `["~/.mozilla"]`. Optional — XDG-convention guesses
    /// cover unmapped apps at lower confidence.
    #[serde(default)]
    pub profile_dirs: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Cleanup {
    pub after_update: bool,
    pub orphan_ignore: Vec<String>,
    /// Where to look for `.pacnew` / `.pacsave` leftovers (#2). `/etc` covers
    /// what pacman actually backs up; a machine that keeps configs elsewhere
    /// can name those dirs too.
    pub config_dirs: Vec<String>,
    /// The diff program the review command suggests. Empty follows
    /// `pacdiff`'s own order: `$DIFFPROG`, then `vimdiff`.
    pub diff_prog: String,
    /// Cached versions `paccache` keeps of each package (#36).
    pub keep_old_packages: u32,
    /// The same for packages no longer installed. More than
    /// `keep_old_packages` has no effect: that prune covers them too.
    pub keep_uninstalled_packages: u32,
}

impl Default for Cleanup {
    fn default() -> Self {
        Self {
            after_update: true,
            orphan_ignore: Vec::new(),
            config_dirs: vec!["/etc".to_string()],
            diff_prog: String::new(),
            keep_old_packages: 3,
            keep_uninstalled_packages: 3,
        }
    }
}

impl Default for General {
    fn default() -> Self {
        Self {
            cache_ttl: 3600,
            aur_helper: String::new(),
            privilege_command: String::new(),
            notifications: Notifications::Never,
            log_keep_count: 10,
            log_level: "info".to_string(),
            color_theme: "dark".to_string(),
            look: "plain".to_string(),
        }
    }
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            pacman: true,
            flatpak: true,
            aur: true,
            cargo: true,
            rustup: true,
            brew: true,
            uv: true,
            pipx: true,
            gobin: true,
            npm: true,
            fwupd: true,
        }
    }
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            flatpak_include_system: true,
            flatpak_include_user: true,
            provider_timeout_secs: 10,
            aur_devel: false,
            stale_services: true,
            arch_news: true,
            mirror_check: true,
        }
    }
}

impl Default for Why {
    fn default() -> Self {
        Self {
            show_transitive: true,
            max_depth: 20,
        }
    }
}

impl Default for Overlap {
    fn default() -> Self {
        Self {
            ignore: Vec::new(),
            min_confidence: "Inferred".to_string(),
            extra_mappings: Vec::new(),
        }
    }
}

/// Log verbosity. Defaults to `Info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

impl LogLevel {
    /// Parse a config string, case-insensitively. Returns `None` if unrecognized.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "error" => Some(Self::Error),
            "warn" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }

    pub fn to_level_filter(self) -> LevelFilter {
        match self {
            Self::Error => LevelFilter::ERROR,
            Self::Warn => LevelFilter::WARN,
            Self::Info => LevelFilter::INFO,
            Self::Debug => LevelFilter::DEBUG,
        }
    }
}

/// Color theme. Defaults to `Dark`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorTheme {
    #[default]
    Dark,
    Light,
    None,
}

impl ColorTheme {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// Layout of the live pacman view (#81). Defaults to `Lands`, the
/// 2026-11-18 rebuild; the trial layouts stay available.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Lands,
    Inline,
    InlineGrow,
    Nom,
    Receipt,
}

impl Layout {
    pub const ALL: [Self; 5] = [
        Self::Lands,
        Self::Inline,
        Self::InlineGrow,
        Self::Nom,
        Self::Receipt,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lands" => Some(Self::Lands),
            "inline" => Some(Self::Inline),
            "inline-grow" => Some(Self::InlineGrow),
            "nom" => Some(Self::Nom),
            "receipt" => Some(Self::Receipt),
            _ => None,
        }
    }
}

/// What an update does about services still running replaced files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RestartServices {
    /// Ask at the end; full auto, with nobody to ask, does what `Auto` does.
    #[default]
    Ask,
    /// Restart the quiet system helpers unasked, and name the rest.
    Auto,
    Never,
}

impl RestartServices {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

/// Look of the TUI (#39).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Look {
    #[default]
    Plain,
    /// Open sections and inline comparisons.
    Bars,
    /// Filled titles and a filled selected row.
    Solid,
}

impl Look {
    pub const ALL: [Self; 3] = [Self::Plain, Self::Bars, Self::Solid];

    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Bars => "bars",
            Self::Solid => "solid",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim().to_ascii_lowercase();
        // Keep the first trial’s colour-only setting working.
        if raw == "color" {
            return Some(Self::Bars);
        }
        Self::ALL.into_iter().find(|l| l.name() == raw)
    }

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }
}

/// Motif of the live pacman view (#81). Chosen by trial; defaults to `Subtle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Motif {
    #[default]
    Subtle,
    Arcade,
}

impl Motif {
    pub const ALL: [Self; 2] = [Self::Subtle, Self::Arcade];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "subtle" => Some(Self::Subtle),
            "arcade" => Some(Self::Arcade),
            _ => None,
        }
    }
}

/// Minimum confidence shown in the overlap report. Defaults to `Inferred`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MinConfidence {
    Confirmed,
    #[default]
    Inferred,
    Unknown,
}

impl MinConfidence {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "confirmed" => Some(Self::Confirmed),
            "inferred" => Some(Self::Inferred),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    /// Does a candidate at `confidence` clear this floor? Shared by the CLI
    /// report and the TUI overlap screen (P5 — they must never disagree).
    pub fn allows(self, confidence: crate::model::Confidence) -> bool {
        use crate::model::Confidence;
        let floor = match self {
            MinConfidence::Confirmed => Confidence::Confirmed,
            MinConfidence::Inferred => Confidence::Inferred,
            MinConfidence::Unknown => Confidence::Unknown,
        };
        confidence <= floor // Ord: Confirmed < Inferred < Unknown
    }
}

impl Overlap {
    /// Validated confidence floor, falling back to the default on an invalid value.
    pub fn min_confidence(&self) -> MinConfidence {
        MinConfidence::parse(&self.min_confidence).unwrap_or_default()
    }
}

impl General {
    /// Validated log level, falling back to the default on an invalid value.
    pub fn log_level(&self) -> LogLevel {
        LogLevel::parse(&self.log_level).unwrap_or_default()
    }

    /// Validated color theme, falling back to the default on an invalid value.
    pub fn look(&self) -> Look {
        Look::parse(&self.look).unwrap_or_default()
    }

    pub fn color_theme(&self) -> ColorTheme {
        ColorTheme::parse(&self.color_theme).unwrap_or_default()
    }
}

impl Config {
    /// Human-readable warnings for values that failed validation and were
    /// replaced with defaults. Empty when everything is valid.
    pub fn validation_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if LogLevel::parse(&self.general.log_level).is_none() {
            warnings.push(format!(
                "general.log_level: invalid value {:?}, using default \"info\"",
                self.general.log_level
            ));
        }
        let tool = self.general.privilege_command.trim();
        if !tool.is_empty() && !crate::executor::sudo::KNOWN.contains(&tool) {
            warnings.push(format!(
                "general.privilege_command: invalid value {tool:?}, using the first of {} found",
                crate::executor::sudo::CANDIDATES.join(", ")
            ));
        }
        if Look::parse(&self.general.look).is_none() {
            warnings.push(format!(
                "general.look: invalid value {:?}, using default \"plain\"",
                self.general.look
            ));
        }
        if ColorTheme::parse(&self.general.color_theme).is_none() {
            warnings.push(format!(
                "general.color_theme: invalid value {:?}, using default \"dark\"",
                self.general.color_theme
            ));
        }
        if MinConfidence::parse(&self.overlap.min_confidence).is_none() {
            warnings.push(format!(
                "overlap.min_confidence: invalid value {:?}, using default \"Inferred\"",
                self.overlap.min_confidence
            ));
        }
        if Layout::parse(&self.update.layout).is_none() {
            warnings.push(format!(
                "update.layout: invalid value {:?}, using default \"inline\"",
                self.update.layout
            ));
        }
        if Motif::parse(&self.update.motif).is_none() {
            warnings.push(format!(
                "update.motif: invalid value {:?}, using default \"subtle\"",
                self.update.motif
            ));
        }
        if RestartServices::parse(&self.update.restart_services).is_none() {
            warnings.push(format!(
                "update.restart_services: invalid value {:?}, using default \"ask\"",
                self.update.restart_services
            ));
        }
        for id in &self.update.ignore_failures {
            if id == "pacman" {
                warnings.push(
                    "update.ignore_failures: \"pacman\" is never ignored — a failed system upgrade always fails the run".to_string(),
                );
            } else if !UPDATABLE.contains(&id.as_str()) {
                warnings.push(format!(
                    "update.ignore_failures: {id:?} is not a source with an update step ({})",
                    UPDATABLE.join(", ")
                ));
            }
        }
        warnings
    }
}

/// Sources with a possible update step. npm also requires a private prefix.
const UPDATABLE: &[&str] = &[
    "aur", "flatpak", "cargo", "rustup", "brew", "uv", "pipx", "gobin", "npm",
];

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Notifications {
    Always,
    OnUpdates,
    Never,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn general_with_theme(theme: &str) -> General {
        General {
            color_theme: theme.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn restarts_are_asked_about_and_only_full_auto_goes_ahead() {
        let mut c = Config::default();
        assert!(!c.update.restarts_itself(false) && c.update.restarts_itself(true));
        c.update.restart_services = "never".into();
        assert!(!c.update.restarts_itself(true));
        c.update.restart_services = "auto".into();
        assert!(c.update.restarts_itself(false));
        assert!(c.validation_warnings().is_empty());
        c.update.restart_services = "always".into();
        assert!(!c.update.restarts_itself(false), "a typo asks");
        assert!(c.validation_warnings()[0].contains("restart_services"));
    }

    #[test]
    fn an_unknown_privilege_command_is_warned_about() {
        let warned = |tool: &str| {
            let mut c = Config::default();
            c.general.privilege_command = tool.into();
            c.validation_warnings()
                .iter()
                .any(|w| w.contains("privilege_command"))
        };
        assert!(warned("please"));
        assert!(!warned("") && !warned("run0") && !warned("sudo-rs"));
    }

    #[test]
    fn color_theme_accessor_parses_known_values() {
        assert_eq!(general_with_theme("light").color_theme(), ColorTheme::Light);
        assert_eq!(general_with_theme("none").color_theme(), ColorTheme::None);
        // case-insensitive
        assert_eq!(general_with_theme("DARK").color_theme(), ColorTheme::Dark);
    }

    #[test]
    fn color_theme_accessor_defaults_on_invalid() {
        assert_eq!(
            general_with_theme("chartreuse").color_theme(),
            ColorTheme::Dark
        );
    }

    #[test]
    fn log_level_accessor_defaults_on_invalid() {
        let g = General {
            log_level: "loud".to_string(),
            ..Default::default()
        };
        assert_eq!(g.log_level(), LogLevel::Info);
    }
}
