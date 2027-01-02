//! Mirrors `config.default.toml`. Enum-like fields are strings, so an invalid value falls back to
//! the default with a warning.

use crate::model::SourceId;
use serde::Deserialize;
use tracing::level_filters::LevelFilter;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Absolute: commands paclens runs or writes down for later have to read the same file.
    #[serde(skip)]
    pub file: Option<String>,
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
    /// Empty means autodetect at every run; a remembered helper would go stale.
    pub aur_helper: String,
    /// The tool privileged steps run under. Empty means the first of
    /// [`CANDIDATES`](crate::executor::sudo::CANDIDATES) on `PATH`.
    pub privilege_command: String,
    pub notifications: Notifications,
    pub log_keep_count: u32,
    pub log_level: String,
    pub color_theme: String,
    // Accepted without an unknown-key warning.
    #[serde(rename = "look")]
    _legacy_look: Option<String>,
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
    pub pnpm: bool,
    pub gh: bool,
    pub mise: bool,
    pub podman: bool,
    pub gearlever: bool,
    pub fwupd: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Scan {
    pub flatpak_include_system: bool,
    pub flatpak_include_user: bool,
    pub provider_timeout_secs: u64,
    /// paru's `--devel`: compares VCS (-git) packages against the upstream HEAD. Slower.
    pub aur_devel: bool,
    /// Reads `/proc/<pid>/maps` of every process this user can see: the most expensive part of a
    /// scan.
    pub stale_services: bool,
    /// One curl to archlinux.org.
    pub arch_news: bool,
    /// Two small curls: the first `core` mirror's `lastsync` against the master's `lastupdate`.
    pub mirror_check: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Update {
    /// Start with full auto on: routine prompts are answered.
    pub auto_answer: bool,
    /// Allow `update --unattended`: nobody looks at what gets installed.
    pub unattended: bool,
    /// How long a tool may print nothing there before it is stopped.
    pub unattended_silence_secs: u64,
    /// Run the sources that ask nothing beside pacman and the AUR helper.
    pub parallel: bool,
    pub hold_console: bool,
    pub pre_commands: Vec<String>,
    pub post_commands: Vec<String>,
    /// While it runs, anything running as you can use sudo without being asked.
    pub sudo_loop: bool,
    /// How often to refresh, in seconds, below sudo's `timestamp_timeout`.
    pub sudo_loop_interval: u64,
    // Files that still name these load without a warning.
    #[serde(rename = "layout")]
    pub(crate) _legacy_layout: Option<String>,
    #[serde(rename = "motif")]
    pub(crate) _legacy_motif: Option<String>,
    /// A failed step is still shown, marked ignored. Never pacman: see [`Update::ignores`].
    pub ignore_failures: Vec<String>,
    pub restart_services: String,
    pub notify_reboot: bool,
}

impl Update {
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

    /// Never pacman: a failed `-Syu` can leave the sync db newer than the installed packages, and
    /// exit 0 would hide it.
    pub fn ignores(&self, source: &SourceId) -> bool {
        match source.as_str() {
            "pacman" | "pre-hook" => false,
            "post-hook" => true,
            _ => self.ignore_failures.contains(&source.0),
        }
    }

    /// Keeps the sudo loop but not the ignore list: a failed removal is a failed removal.
    pub fn for_removal(&self) -> Self {
        Self {
            ignore_failures: Vec::new(),
            parallel: false,
            ..self.clone()
        }
    }

    /// `None` when the loop is off. Never faster than every 30s.
    pub fn loop_interval(&self) -> Option<std::time::Duration> {
        self.sudo_loop
            .then(|| std::time::Duration::from_secs(self.sudo_loop_interval.max(30)))
    }
}

impl Default for Update {
    fn default() -> Self {
        Self {
            auto_answer: false,
            unattended: false,
            unattended_silence_secs: 3600,
            parallel: false,
            hold_console: false,
            pre_commands: Vec::new(),
            post_commands: Vec::new(),
            sudo_loop: true,
            sudo_loop_interval: 60,
            _legacy_layout: None,
            _legacy_motif: None,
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

#[derive(Debug, Clone, Deserialize)]
pub struct ExtraMapping {
    pub flatpak_id: String,
    pub pacman_name: String,
    #[serde(default)]
    pub alt_names: Vec<String>,
    /// `~/`-relative, e.g. `["~/.mozilla"]`. Without it the paths are guessed at lower confidence.
    #[serde(default)]
    pub profile_dirs: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Cleanup {
    pub after_update: bool,
    pub orphan_ignore: Vec<String>,
    /// Where to look for `.pacnew` / `.pacsave` leftovers.
    pub config_dirs: Vec<String>,
    /// Empty follows `pacdiff`'s own order: `$DIFFPROG`, then `vimdiff`.
    pub diff_prog: String,
    /// Cached versions `paccache` keeps of each package.
    pub keep_old_packages: u32,
    /// For packages no longer installed. More than `keep_old_packages` has no effect: that prune
    /// covers them too.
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
            color_theme: "terminal".to_string(),
            _legacy_look: None,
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
            pnpm: true,
            gh: true,
            mise: true,
            podman: true,
            gearlever: true,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

impl LogLevel {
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

/// Named palettes affect only the full-screen interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorTheme {
    #[default]
    Terminal,
    Dark,
    Light,
    None,
    Named(&'static str),
}

impl ColorTheme {
    pub const CHOICES: &[&str] = &[
        "terminal",
        "catppuccin-mocha",
        "rose-pine",
        "everforest",
        "gruvbox",
        "nord",
        "kanagawa",
        "flexoki-dark",
        "catppuccin-latte",
        "gruvbox-light",
        "flexoki-light",
    ];
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" | "light" | "terminal" => Some(Self::Terminal),
            "none" => Some(Self::None),
            name => Self::CHOICES
                .iter()
                .find(|&&n| n == name)
                .map(|n| Self::Named(n)),
        }
    }
}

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
    pub fn name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::Never => "never",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Ask => Self::Auto,
            Self::Auto => Self::Never,
            Self::Never => Self::Ask,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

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
    pub fn min_confidence(&self) -> MinConfidence {
        MinConfidence::parse(&self.min_confidence).unwrap_or_default()
    }
}

impl Config {
    /// `--config PATH` again, for another paclens; nothing for the default.
    pub fn file_args(&self) -> Vec<String> {
        let path = self.file.clone();
        path.map_or_else(Vec::new, |p| vec!["--config".into(), p])
    }
}

impl General {
    pub fn log_level(&self) -> LogLevel {
        LogLevel::parse(&self.log_level).unwrap_or_default()
    }

    pub fn color_theme(&self) -> ColorTheme {
        ColorTheme::parse(&self.color_theme).unwrap_or_default()
    }
}

impl Config {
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
        if ColorTheme::parse(&self.general.color_theme).is_none() {
            warnings.push(format!(
                "general.color_theme: invalid value {:?}, using default \"terminal\"",
                self.general.color_theme
            ));
        }
        if MinConfidence::parse(&self.overlap.min_confidence).is_none() {
            warnings.push(format!(
                "overlap.min_confidence: invalid value {:?}, using default \"Inferred\"",
                self.overlap.min_confidence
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
    "aur",
    "flatpak",
    "cargo",
    "rustup",
    "brew",
    "uv",
    "pipx",
    "gobin",
    "npm",
    "pnpm",
    "gh",
    "mise",
    "podman",
    "gearlever",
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
        assert_eq!(
            general_with_theme("light").color_theme(),
            ColorTheme::Terminal
        );
        assert_eq!(general_with_theme("none").color_theme(), ColorTheme::None);
        assert_eq!(
            general_with_theme("DARK").color_theme(),
            ColorTheme::Terminal
        );
    }

    #[test]
    fn color_theme_accessor_defaults_on_invalid() {
        assert_eq!(
            general_with_theme("chartreuse").color_theme(),
            ColorTheme::Terminal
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
