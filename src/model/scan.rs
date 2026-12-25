//! The assembled result of a scan (design §7).
//!
//! This is the single source of truth (principle P5): the TUI, `why`, and the
//! overlap detector all read from a `ScanResult`. The dependency graph and
//! overlap results are *not* stored here — they are recomputed from this on
//! load (design §7).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Package, PendingUpdate, Source};

/// Bump on any breaking change to `ScanResult`. A cache with a mismatched
/// version is discarded and re-scanned (design §7).
/// v2: `Source.accurate_updates` + `Package.runtime` (0.1.0).
/// v3: `flatpak_profile_sizes` (0.2.0).
/// v4: flatpak `Package.size_bytes` populated (0.2.0) — data enrichment;
/// bumped so stale caches rescan instead of showing unknown sizes.
/// v5: foreign packages split into the `aur` source (0.3.0).
/// v6: `profile_dir_sizes` — migration advisory probe (0.3.0).
/// v7: `CacheSizes` reclaimable + paru build cache (0.3.0, cleanup honesty).
/// v8: `aur_helper` — which helper the scan used, so the planner builds the
/// update step for the one actually installed rather than assuming paru.
/// v9: `aur_cache_bytes` replaces `paru_cache_bytes` — the build cache follows
/// the detected helper instead of always being paru's.
/// v10: `aur_helper` widens from the resolved helper to the whole
/// `HelperChoice`, so the dashboard can say *why* — a stale pin needs the name
/// that was configured, which the resolved value has already thrown away.
/// v16: `Package::repo_version` — what the configured repos offer, when that
/// differs from what is installed. Feeds the check for packages no repo can
/// reach any more (#78).
/// v15: one flatpak source instead of two, and `Package::scope` carries which
/// installation a flatpak lives in (design §13, 2026-09-07). A v14 cache holds
/// `flatpak-user` / `flatpak-system` ids that nothing matches any more, so it
/// must be discarded rather than read.
/// v17: source scan failures are retained, so an empty failed check is not a zero.
/// v20: `mirror` — the first `core` server's marker against the master's (#6).
/// v21: that marker is the mirror's `lastsync`, not its `lastupdate`; a v20
/// cache holds the rejected metric and must not be read as the new one.
/// v22: rescan to recover distinct installed Flatpak refs.
/// v23: preserve named Flatpak installations.
/// v24: separate inventory and ownership failures from update failures.
/// v25: size estimates and filesystem samples for listed pacman upgrades.
/// v27: core packages upgraded since the boot.
/// v28: rescan to read each update's size.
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
            "pacman download <= {} net {}{}",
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
    /// Regular archive filenames at scan time. None means unreadable or unchecked.
    #[serde(default)]
    pub cached_archives: Option<Vec<String>>,
    #[serde(default)]
    pub pacman_estimate: Option<UpgradeEstimate>,
    /// Scan-time evidence only. Recheck before dispatching a cached plan.
    #[serde(default)]
    pub npm_prefix: Option<Result<String, String>>,
    /// Local AUR names absent from a complete sync inventory. Never user holds.
    #[serde(default)]
    pub aur_only: std::collections::BTreeSet<String>,
    pub cache_sizes: CacheSizes,
    /// `~/.var/app/<id>` size per Flatpak app that has one — user data the
    /// overlap tradeoff weighs (design §9 heuristic 2). Apps without a
    /// profile dir are absent.
    #[serde(default)]
    pub flatpak_profile_sizes: std::collections::HashMap<String, u64>,
    /// Sizes of profile directories the migration advisory cares about
    ///, keyed by the `~/`-relative path. Only directories that exist
    /// are present. Which paths get probed is decided by the pure
    /// `analyzer::migrate::probe_paths`; the scanner just measures them.
    #[serde(default)]
    pub profile_dir_sizes: std::collections::HashMap<String, u64>,
    /// What the AUR helper resolved to, *and how*. Recorded rather than
    /// re-detected because the planner is pure over a `ScanResult` (P5) — it
    /// cannot look at `PATH`, and a plan that names a helper the scan did not
    /// use would be a plan for a different machine.
    ///
    /// The whole choice is kept, not just the resolved helper: explaining a
    /// stale pin needs the name that was *configured*, and resolving throws
    /// that away.
    #[serde(default)]
    pub aur_helper: crate::providers::aur::HelperChoice,
    /// The kernel this machine is running on, and whether its modules are
    /// still on disk. Two facts read from `/proc` and the filesystem; whether
    /// they mean "reboot required" is the analyzer's call (#3).
    #[serde(default)]
    pub kernel: Option<crate::analyzer::kernel::RunningKernel>,
    /// `.pacnew` / `.pacsave` files found under the config dirs (#2). Paths
    /// and mtimes only — what they mean, and what to do about them, is the
    /// analyzer's.
    #[serde(default)]
    pub pacfiles: Vec<crate::analyzer::pacfiles::PacFile>,
    #[serde(default)]
    pub services_checked: bool,
    #[serde(default)]
    pub pacfiles_checked: bool,
    /// Processes holding files an upgrade replaced (#4). Only the ones this
    /// user can see: reading another user's `/proc/<pid>/maps` needs
    /// privilege, and paclens does not take any to look.
    #[serde(default)]
    pub stale_processes: Vec<crate::analyzer::services::StaleProcess>,
    /// What architectures pacman accepts and each repo serves (#78).
    #[serde(default)]
    pub repo_arch: crate::providers::pacman::RepoArch,
    /// Recent Arch news posts (#1); which ones matter is the analyzer's call.
    #[serde(default)]
    pub news: Vec<crate::providers::news::NewsItem>,
    /// The first `core` server's `lastsync` against the master's
    /// `lastupdate` (#6). `None`: the check did not run.
    #[serde(default)]
    pub mirror: Option<crate::providers::mirror::MirrorCheck>,
    /// Missing inventory or ownership evidence, independent of update health.
    #[serde(default)]
    pub overlap_failures: std::collections::HashSet<super::SourceId>,
    /// What each installed AUR package needed only to be built (#34).
    #[serde(default)]
    pub build_deps: std::collections::BTreeMap<String, Vec<String>>,
    /// How long each source's update check took, in ms, for the next scan's
    /// estimate (#62).
    #[serde(default)]
    pub check_ms: std::collections::BTreeMap<String, u64>,
    /// Commands installed more than once, across sources (#18).
    #[serde(default)]
    pub shadows: Vec<crate::analyzer::shadows::Shadow>,
}

impl ScanResult {
    /// Keep unresolved lanes in view until their inventory and update checks
    /// land. Availability alone says nothing about an inventory-only source.
    pub fn visible_sources(&self) -> impl Iterator<Item = &Source> {
        self.sources.iter().filter(|s| {
            s.unchecked()
                || s.scan_error.is_some()
                || self.packages.iter().any(|p| p.source_id == s.id)
                || self.updates.iter().any(|u| u.source_id == s.id)
        })
    }

    pub fn estimate_line(&self, plan: &super::ActionPlan) -> Option<String> {
        let mut unknown = Vec::new();
        let mut known = None;
        for step in &plan.steps {
            if step.kind != super::ActionKind::Update {
                continue;
            }
            if step.source_id == super::SourceId::pacman()
                && let Some(e) = &self.pacman_estimate
            {
                known = Some(e.summary());
            } else if !unknown.contains(&step.source_id.as_str()) {
                unknown.push(step.source_id.as_str());
            }
        }
        if known.is_none() {
            return (!unknown.is_empty()).then(|| format!("Size unknown: {}", unknown.join(",")));
        }
        let mut line = format!(
            "Est. {}: {}",
            crate::format::relative_time(self.scanned_at),
            known.as_deref().unwrap_or_default()
        );
        if !unknown.is_empty() {
            line.push_str(" + ");
            line.push_str(&unknown.join(","));
            line.push_str(" unknown");
        }
        Some(line)
    }

    /// Why this source cannot be updated, when the reason is more specific
    /// than "not found".
    ///
    /// Shared by the CLI status table and the TUI dashboard so the two can
    /// never word it differently (P5). Derived rather than stored: both facts
    /// it reads are already in the scan.
    pub fn unavailable_reason(&self, id: &super::SourceId) -> Option<&'static str> {
        let source = self.sources.iter().find(|s| &s.id == id)?;
        if source.available {
            return None;
        }
        if id == &super::SourceId::aur() && self.aur_helper.helper().is_none() {
            // A missing pacman takes the aur source down too, and that is a
            // different sentence.
            return Some("no helper");
        }
        if id == &super::SourceId::cargo() && !source.accurate_updates {
            // Not an alarm: a machine with no `cargo-update` is not broken,
            // it just has no update path. "inventory" says paclens knows what
            // is installed and checked nothing else.
            return Some("inventory");
        }
        None
    }

    /// The sentence explaining a degraded source, for the pane that has room
    /// for one. `None` when there is nothing to explain.
    ///
    /// Same split as the aur source has always had: the row says *that* a
    /// source cannot update, in the width a table cell allows, and this says
    /// *why* and what fixes it.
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

    /// The same sentence, short enough for the dashboard's system pane — one
    /// row, 44 columns, the width the aur helper's own compact note is
    /// written to.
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
        if id == &super::SourceId::aur() {
            return self.aur_helper.compact_note();
        }
        if id == &super::SourceId::cargo() && self.cargo_cannot_update() {
            return Some("cargo: inventory only - install cargo-update".to_string());
        }
        self.cached_index(id)
            .map(|cmd| format!("{id}: cached index; run {cmd}"))
    }

    /// The command that refreshes `id`'s index, when this scan's count for
    /// it was read against a cached one (#17).
    fn cached_index(&self, id: &super::SourceId) -> Option<&'static str> {
        if !self.sources.iter().any(|s| &s.id == id && s.counts_floor()) {
            return None;
        }
        crate::providers::simple::SIMPLE
            .iter()
            .find(|r| r.id == id.as_str())?
            .refresh
    }

    /// Should this source's row carry the warning marker?
    ///
    /// Only when the source *works* but is not what the config asked for — a
    /// stale helper pin. A source missing an optional tool is not a fault to
    /// flag: it reads as unavailable already, and marking it says something
    /// went wrong when nothing did (user decision 2026-09-12).
    pub fn source_warning(&self, id: &super::SourceId) -> bool {
        id == &super::SourceId::aur() && self.aur_helper.differs_from_config()
    }

    /// paclens lists this source but never updates it.
    pub fn reports_only(&self, id: &super::SourceId) -> bool {
        Self::report_only(id) || (id == &super::SourceId::npm() && self.npm_note().is_some())
    }

    /// A simple-source row with no update command.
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

    /// What the source of `id` can answer (design §13, 2026-09-07).
    ///
    /// A package whose source the scan has no row for gets
    /// [`SourceCapabilities::UNKNOWN`] — it claims nothing rather than being
    /// assumed to be shaped like pacman.
    pub fn capabilities(&self, id: &super::SourceId) -> super::SourceCapabilities {
        self.sources
            .iter()
            .find(|s| &s.id == id)
            .map(|s| s.kind.capabilities())
            .unwrap_or(super::SourceCapabilities::UNKNOWN)
    }

    /// A placeholder for the moment between opening the TUI cold and the first
    /// background scan landing. Never cached.
    pub fn empty() -> Self {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: Vec::new(),
            packages: Vec::new(),
            updates: Vec::new(),
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: CacheSizes::default(),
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

/// Cache/disk-usage figures gathered during a scan; `None` = not measured.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheSizes {
    pub pacman_cache_bytes: Option<u64>,
    /// The `paccache` command the configured keep-counts ask for (#36). Kept
    /// with the figure measured for it, so the two always match.
    #[serde(default)]
    pub paccache: String,
    /// What [`paccache`](Self::paccache) would actually free (its dry run) — the honest
    /// number next to the total, which is mostly current-version tarballs
    /// (design §3, 2026-07-14). `None` = no paccache.
    #[serde(default)]
    pub pacman_cache_reclaimable_bytes: Option<u64>,
    /// `~/.cache/<helper>` — AUR build cache (clones + built packages) for
    /// whichever helper the scan used. `None` when there is no helper, or the
    /// directory does not exist yet.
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
    fn a_live_brew_has_no_note() {
        let mut scan = ScanResult::empty();
        scan.sources.push(brew_source(true));
        assert_eq!(scan.source_note(&super::super::SourceId::brew()), None);
    }
}
