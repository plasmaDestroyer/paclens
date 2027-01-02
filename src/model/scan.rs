//! The one source of truth. The graph and overlaps are recomputed from it on load, never stored.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Package, PendingUpdate, Source};

/// Bump on any breaking change to `ScanResult`, and when old caches must be rescanned.
/// A cache with another version is discarded.
pub const SCHEMA_VERSION: u32 = 28;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeEstimate {
    pub download_upper_bytes: u64,
    pub net_bytes: i64,
    pub cache_free_bytes: Option<u64>,
    pub root_free_bytes: Option<u64>,
    #[serde(default)]
    pub shared_filesystem: Option<bool>,
    /// First configured cache directory when more than one is listed.
    #[serde(default)]
    pub measured_cache_dir: Option<String>,
}

impl UpgradeEstimate {
    pub fn summary(&self) -> String {
        use crate::format::human_bytes;
        let mut line = format!(
            "pacman: about {} to download, {}{} on disk",
            human_bytes(self.download_upper_bytes),
            if self.net_bytes < 0 { "-" } else { "+" },
            human_bytes(self.net_bytes.unsigned_abs())
        );
        if let Some(path) = &self.measured_cache_dir {
            line.push_str(&format!(
                " / cache {}",
                crate::format::display_command(std::slice::from_ref(path))
            ));
        }
        for (name, free, need) in [
            ("cache", self.cache_free_bytes, self.download_upper_bytes),
            ("root", self.root_free_bytes, self.net_bytes.max(0) as u64),
        ] {
            match free {
                None => line.push_str(&format!(" / {name} free unknown")),
                Some(n) if n < need => line.push_str(&format!(" / low {name} space")),
                _ => {}
            }
        }
        match (
            self.shared_filesystem,
            self.cache_free_bytes,
            self.root_free_bytes,
        ) {
            (Some(false), _, _) => {}
            (Some(true), Some(cache), Some(root)) => {
                let combined =
                    u128::from(self.download_upper_bytes) + self.net_bytes.max(0) as u128;
                if u128::from(cache.min(root)) < combined {
                    line.push_str(" / low combined space");
                }
            }
            _ => line.push_str(" / combined space unknown"),
        }
        line
    }
}

#[test]
fn shared_space_counts_download_and_positive_growth() {
    let mut e = UpgradeEstimate {
        download_upper_bytes: 80,
        net_bytes: 30,
        cache_free_bytes: Some(100),
        root_free_bytes: Some(105),
        shared_filesystem: Some(true),
        measured_cache_dir: Some("/cache/one".into()),
    };
    assert!(e.summary().contains("low combined space") && e.summary().contains("/cache/one"));
    e.shared_filesystem = Some(false);
    assert!(!e.summary().contains("combined"));
    e.shared_filesystem = None;
    assert!(e.summary().contains("combined space unknown"));
    e.shared_filesystem = Some(true);
    e.net_bytes = -10;
    assert!(!e.summary().contains("low"));
}

#[test]
fn space_warnings_distinguish_missing_from_low() {
    let mut e = UpgradeEstimate {
        download_upper_bytes: 100,
        net_bytes: -10,
        cache_free_bytes: None,
        root_free_bytes: Some(0),
        shared_filesystem: None,
        measured_cache_dir: None,
    };
    assert!(e.summary().contains("cache free unknown"));
    assert!(!e.summary().contains("low root"));
    e.net_bytes = 1;
    e.cache_free_bytes = Some(99);
    assert!(e.summary().contains("low cache space / low root space"));
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanResult {
    pub schema_version: u32,
    pub scanned_at: DateTime<Utc>,
    pub sources: Vec<Source>,
    pub packages: Vec<Package>,
    pub updates: Vec<PendingUpdate>,
    #[serde(default)]
    pub distro: super::Distro,
    /// Regular archive filenames at scan time. `None` means unreadable or unchecked.
    #[serde(default)]
    pub cached_archives: Option<Vec<String>>,
    #[serde(default)]
    pub pacman_estimate: Option<UpgradeEstimate>,
    /// Scan-time evidence only. Recheck before running a cached plan.
    #[serde(default)]
    pub npm_prefix: Option<Result<String, String>>,
    /// Local AUR names absent from a complete sync inventory. Never user holds.
    #[serde(default)]
    pub aur_only: std::collections::BTreeSet<String>,
    pub cache_sizes: CacheSizes,
    /// Flatpak's own list. It knows extensions, pins and the SDKs; a name search does not.
    #[serde(default)]
    pub flatpak_unused: Vec<super::RuntimeRef>,
    /// What the next `flatpak update` removes. `None`: not looked up.
    #[serde(default)]
    pub flatpak_removes: Option<Vec<super::RuntimeRef>>,
    /// `~/.var/app/<id>` size per Flatpak app; apps without that dir are absent.
    #[serde(default)]
    pub flatpak_profile_sizes: std::collections::HashMap<String, u64>,
    /// Keyed by `~/`-relative path; only directories that exist are present.
    #[serde(default)]
    pub profile_dir_sizes: std::collections::HashMap<String, u64>,
    /// The whole choice, not only the helper: explaining a stale pin needs the configured name.
    #[serde(default)]
    pub aur_helper: crate::providers::aur::HelperChoice,
    #[serde(default)]
    pub kernel: Option<crate::analyzer::kernel::RunningKernel>,
    #[serde(default)]
    pub pacfiles: Vec<crate::analyzer::pacfiles::PacFile>,
    #[serde(default)]
    pub services_checked: bool,
    #[serde(default)]
    pub pacfiles_checked: bool,
    /// Only processes this user may read.
    #[serde(default)]
    pub stale_processes: Vec<crate::analyzer::services::StaleProcess>,
    #[serde(default)]
    pub repo_arch: crate::providers::pacman::RepoArch,
    #[serde(default)]
    pub news: Vec<crate::providers::news::NewsItem>,
    /// `None`: the check did not run.
    #[serde(default)]
    pub mirror: Option<crate::providers::mirror::MirrorCheck>,
    /// Missing inventory or ownership evidence, independent of update health.
    #[serde(default)]
    pub overlap_failures: std::collections::HashSet<super::SourceId>,
    /// What each installed AUR package needed only to be built.
    #[serde(default)]
    pub build_deps: std::collections::BTreeMap<String, Vec<String>>,
    /// How long each source's update check took, in ms.
    #[serde(default)]
    pub check_ms: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub shadows: Vec<crate::analyzer::shadows::Shadow>,
}

impl ScanResult {
    /// Sources still being checked stay in view.
    pub fn visible_sources(&self) -> impl Iterator<Item = &Source> {
        self.sources.iter().filter(|s| {
            s.unchecked()
                || s.scan_error.is_some()
                || self.system_left_out(&s.id)
                || self.packages.iter().any(|p| p.source_id == s.id)
                || self.updates.iter().any(|u| u.source_id == s.id)
        })
    }

    /// Nobody here updates the system itself, and that has to be said.
    fn system_left_out(&self, id: &super::SourceId) -> bool {
        id == &super::SourceId::pacman() && self.sources.iter().any(|s| &s.id == id && !s.available)
    }

    pub fn unused_runtimes(&self) -> Vec<&Package> {
        let unused = |p: &&Package| self.flatpak_unused.iter().any(|r| r.is(p));
        self.packages.iter().filter(unused).collect()
    }

    /// Flatpak did not say what this update removes. As root it looks in root's home for the apps
    /// that need a runtime, so the list made as you does not hold.
    pub fn may_remove_more(&self, step: &super::ActionStep) -> bool {
        step.kind == super::ActionKind::Update
            && step.source_id == super::SourceId::flatpak()
            && (step.privileged || self.flatpak_removes.is_none())
    }

    /// The unused runtimes this Flatpak update takes away, as flatpak listed them.
    pub fn removed_by(&self, step: &super::ActionStep) -> Vec<&super::RuntimeRef> {
        let here = |r: &&super::RuntimeRef| {
            let whole = crate::providers::flatpak::update_command(&r.installation);
            !self.may_remove_more(step)
                && step.kind == super::ActionKind::Update
                && step.command.starts_with(&whole)
        };
        self.flatpak_removes.iter().flatten().filter(here).collect()
    }

    /// What the tool does beyond what its command says.
    pub fn step_note(&self, step: &super::ActionStep) -> Option<String> {
        if step.kind != super::ActionKind::Update {
            return None;
        }
        if step.source_id == super::SourceId::pacman() && self.distro == super::Distro::Garuda {
            return Some("answers some of pacman's questions itself".into());
        }
        if step.system_db && self.distro == super::Distro::Omarchy {
            return Some("updates the system and the AUR, whichever is selected".into());
        }
        if step.source_id.as_str() == "podman" {
            return Some("restarts the containers it updates".into());
        }
        if step.source_id != super::SourceId::flatpak() {
            return None;
        }
        if self.may_remove_more(step) {
            return Some("may also remove unused end-of-life runtimes and old drivers, and replace renamed apps".into());
        }
        let goes = self.removed_by(step);
        let keep = crate::providers::flatpak::pin_command(goes.first()?).join(" ");
        let titles: Vec<String> = goes.iter().map(|r| r.title()).collect();
        Some(format!(
            "also removes {}: {} · to keep one: {keep}",
            crate::format::count(goes.len(), "unused runtime"),
            titles.join(", ")
        ))
    }

    pub fn estimate_line(&self, plan: &super::ActionPlan) -> Option<String> {
        let mut others = false;
        let mut known = None;
        for step in &plan.steps {
            if step.kind != super::ActionKind::Update {
                continue;
            }
            if step.source_id == super::SourceId::pacman()
                && let Some(e) = &self.pacman_estimate
            {
                known = Some(e.summary());
            } else {
                others = true;
            }
        }
        // Only pacman says beforehand. No line at all beats "unknown".
        let mut line: String = known?;
        if others {
            line.push_str("; others unknown");
        }
        Some(line)
    }

    pub fn unavailable_reason(&self, id: &super::SourceId) -> Option<&'static str> {
        let source = self.sources.iter().find(|s| &s.id == id)?;
        if source.available {
            return None;
        }
        if self.system_left_out(id) {
            return Some(match self.distro {
                super::Distro::Image => "system image",
                _ => "not covered",
            });
        }
        if id == &super::SourceId::aur() && self.aur_helper.helper().is_none() {
            // A missing pacman takes the aur source down too, and says so differently.
            return Some("no helper");
        }
        if id == &super::SourceId::cargo() && !source.accurate_updates {
            // Not a fault: without `cargo-update` paclens only knows what is installed.
            return Some("inventory");
        }
        None
    }

    pub fn source_note(&self, id: &super::SourceId) -> Option<String> {
        if id == &super::SourceId::npm()
            && let Some(note) = self.npm_note()
        {
            return Some(note);
        }
        if let Some(error) = self
            .sources
            .iter()
            .find(|s| &s.id == id)?
            .scan_error
            .as_ref()
        {
            return Some(format!("{id}: scan failed - {error}"));
        }
        if self.system_left_out(id) {
            return Some(match self.distro {
                super::Distro::Image => {
                    format!("{id}: the system updates as one image, not through paclens")
                }
                _ => format!("{id}: paclens does not update the packages of this system"),
            });
        }
        if id == &super::SourceId::aur() {
            return self.aur_helper.note();
        }
        if id == &super::SourceId::cargo() && self.cargo_cannot_update() {
            return Some("cargo: install cargo-update for update detection".to_string());
        }
        match (Self::report_only(id), self.cached_index(id)) {
            (true, Some(cmd)) => Some(format!(
                "{id}: report-only, cached index - `{cmd}` refreshes it"
            )),
            (true, None) => Some(format!("{id}: report-only - paclens does not update it")),
            (false, Some(cmd)) => Some(format!(
                "{id}: counts from a cached index - `{cmd}` refreshes it"
            )),
            (false, None) => None,
        }
    }

    pub fn npm_note(&self) -> Option<String> {
        if !self
            .sources
            .iter()
            .any(|s| s.id == super::SourceId::npm() && s.available)
        {
            return None;
        }
        match &self.npm_prefix {
            Some(Ok(_)) => None,
            Some(Err(reason)) => Some(format!("npm: report-only - {}", reason.escape_default())),
            None => Some("npm: report-only - unchecked".into()),
        }
    }

    pub fn source_note_compact(&self, id: &super::SourceId) -> Option<String> {
        if id == &super::SourceId::npm()
            && let Some(note) = self.npm_note()
        {
            return Some(note);
        }
        if self
            .sources
            .iter()
            .any(|s| &s.id == id && s.scan_error.is_some())
        {
            return Some(format!("{id}: scan failed (see log)"));
        }
        if self.system_left_out(id) {
            return self.source_note(id);
        }
        if id == &super::SourceId::aur() {
            return self.aur_helper.compact_note();
        }
        if id == &super::SourceId::cargo() && self.cargo_cannot_update() {
            return Some("cargo: inventory only - install cargo-update".to_string());
        }
        self.cached_index(id)
            .map(|cmd| format!("{id}: cached index; run {cmd}"))
    }

    /// The refresh command, when this scan's count came from a cached index.
    fn cached_index(&self, id: &super::SourceId) -> Option<&'static str> {
        if !self.sources.iter().any(|s| &s.id == id && s.counts_floor()) {
            return None;
        }
        crate::providers::simple::SIMPLE
            .iter()
            .find(|r| r.id == id.as_str())?
            .refresh
    }

    /// Only when the source works but is not what the config asked for.
    /// A missing optional tool is not a fault.
    pub fn source_warning(&self, id: &super::SourceId) -> bool {
        id == &super::SourceId::aur() && self.aur_helper.differs_from_config()
    }

    /// paclens lists this source but never updates it.
    pub fn reports_only(&self, id: &super::SourceId) -> bool {
        Self::report_only(id) || (id == &super::SourceId::npm() && self.npm_note().is_some())
    }

    fn report_only(id: &super::SourceId) -> bool {
        crate::providers::simple::SIMPLE
            .iter()
            .any(|r| r.id == id.as_str() && r.update.is_none())
    }

    fn cargo_cannot_update(&self) -> bool {
        self.sources
            .iter()
            .any(|s| s.id == super::SourceId::cargo() && !s.accurate_updates)
    }

    /// A source the scan has no row for claims nothing.
    pub fn capabilities(&self, id: &super::SourceId) -> super::SourceCapabilities {
        self.sources
            .iter()
            .find(|s| &s.id == id)
            .map(|s| s.kind.capabilities())
            .unwrap_or(super::SourceCapabilities::UNKNOWN)
    }

    /// For a cold start, before the first scan lands. Never cached.
    pub fn empty() -> Self {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: Vec::new(),
            packages: Vec::new(),
            updates: Vec::new(),
            distro: Default::default(),
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: CacheSizes::default(),
            flatpak_unused: Vec::new(),
            flatpak_removes: None,
            flatpak_profile_sizes: Default::default(),
            profile_dir_sizes: Default::default(),
            aur_helper: Default::default(),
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
}

/// `None` = not measured.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheSizes {
    pub pacman_cache_bytes: Option<u64>,
    /// Kept with the figure measured for it, so the two always match.
    #[serde(default)]
    pub paccache: String,
    /// What [`paccache`](Self::paccache) would free (its dry run). `None` = no paccache.
    #[serde(default)]
    pub pacman_cache_reclaimable_bytes: Option<u64>,
    /// `~/.cache/<helper>`: clones and built packages.
    #[serde(default)]
    pub aur_cache_bytes: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_scan_is_truly_empty_and_current_schema() {
        let s = ScanResult::empty();
        assert_eq!(s.schema_version, SCHEMA_VERSION);
        assert!(s.sources.is_empty());
        assert!(s.packages.is_empty());
        assert!(s.updates.is_empty());
        assert_eq!(s.cache_sizes, CacheSizes::default());
    }

    fn brew_source(accurate: bool) -> super::super::Source {
        super::super::Source {
            id: super::super::SourceId::brew(),
            kind: super::super::SourceKind::Brew,
            available: true,
            last_scanned: Some(chrono::Utc::now()),
            accurate_updates: accurate,
            scan_error: None,
        }
    }

    #[test]
    fn visibility_depends_on_inventory_updates_errors_and_unfinished_checks() {
        let mut scan = ScanResult::empty();
        scan.sources.push(brew_source(true));
        assert_eq!(scan.visible_sources().count(), 0);
        scan.sources[0].available = false;
        assert_eq!(scan.visible_sources().count(), 0);
        scan.sources[0].scan_error = Some("failed".into());
        assert_eq!(scan.visible_sources().count(), 1);
        scan.sources[0].scan_error = None;
        scan.sources[0].last_scanned = None;
        assert_eq!(scan.visible_sources().count(), 0);
        scan.sources[0].available = true;
        assert_eq!(scan.visible_sources().count(), 1);
        scan.sources[0].last_scanned = Some(scan.scanned_at);
        scan.updates.push(PendingUpdate {
            source_id: scan.sources[0].id.clone(),
            package_name: "bat".into(),
            current_version: "1".into(),
            available_version: "2".into(),
            size: Default::default(),
        });
        assert_eq!(scan.visible_sources().count(), 1);
    }

    #[test]
    fn cached_brew_note_names_the_refresh_command() {
        let mut scan = ScanResult::empty();
        scan.sources.push(brew_source(false));
        let id = super::super::SourceId::brew();
        assert_eq!(
            scan.source_note(&id).as_deref(),
            Some("brew: counts from a cached index - `brew update` refreshes it")
        );
        let compact = scan.source_note_compact(&id).expect("compact");
        assert_eq!(compact, "brew: cached index; run brew update");
        assert!(compact.chars().count() <= 44);
    }

    #[test]
    fn cached_fwupd_is_report_only_and_names_its_refresh() {
        let mut scan = ScanResult::empty();
        let mut fw = brew_source(false);
        fw.id = super::super::SourceId("fwupd".to_string());
        fw.kind = super::super::SourceKind::Fwupd;
        scan.sources.push(fw);
        let id = super::super::SourceId("fwupd".to_string());
        assert_eq!(
            scan.source_note(&id).as_deref(),
            Some("fwupd: report-only, cached index - `fwupdmgr refresh` refreshes it")
        );
        assert_eq!(
            scan.source_note_compact(&id).as_deref(),
            Some("fwupd: cached index; run fwupdmgr refresh")
        );
        assert!(scan.reports_only(&id));
        assert!(!scan.reports_only(&super::super::SourceId::brew()));
    }

    #[test]
    fn a_system_paclens_cannot_update_is_shown_and_says_why() {
        let mut scan = ScanResult::empty();
        let mut pacman = brew_source(true);
        pacman.id = super::super::SourceId::pacman();
        pacman.available = false;
        scan.sources.push(pacman);
        let id = super::super::SourceId::pacman();
        assert_eq!(scan.visible_sources().count(), 1);
        assert_eq!(scan.unavailable_reason(&id), Some("not covered"));
        scan.distro = crate::model::Distro::Image;
        assert_eq!(scan.unavailable_reason(&id), Some("system image"));
        assert!(scan.source_note(&id).unwrap().contains("as one image"));
    }

    #[test]
    fn a_live_brew_has_no_note() {
        let mut scan = ScanResult::empty();
        scan.sources.push(brew_source(true));
        assert_eq!(scan.source_note(&super::super::SourceId::brew()), None);
    }
}
