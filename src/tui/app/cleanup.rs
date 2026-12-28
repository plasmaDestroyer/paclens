use super::*;

impl App {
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
}
