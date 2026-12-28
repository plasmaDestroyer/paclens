use super::*;

impl App {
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
                    // An empty source stays out of the table until it has
                    // something to say, rather than coming and going.
                    let seen = self.scan.sources.iter().find(|s| s.id == id);
                    if let Some(at) = seen.and_then(|s| s.last_scanned)
                        && let Some(s) = scan.sources.iter_mut().find(|s| s.id == id)
                    {
                        s.last_scanned = Some(at);
                    }
                    continue;
                }
                scan.packages.extend(previous);
                scan.updates.extend(previous_updates);
                carried.insert(id);
            }
        }
        let started = self.scan_started;
        // What lands only with the finished scan is carried too, or the
        // findings blink out of the attention pane during a refresh.
        let old = &mut self.scan;
        if self.whole {
            // What is on screen is as old as its oldest numbers.
            scan.scanned_at = old.scanned_at;
        }
        scan.kernel = scan.kernel.or(old.kernel.take());
        scan.pacfiles = std::mem::take(&mut old.pacfiles);
        scan.pacfiles_checked = old.pacfiles_checked;
        scan.stale_processes = std::mem::take(&mut old.stale_processes);
        scan.services_checked = old.services_checked;
        scan.news = std::mem::take(&mut old.news);
        scan.mirror = old.mirror.take();
        scan.shadows = old.shadows.clone();
        scan.repo_arch = std::mem::take(&mut old.repo_arch);
        scan.build_deps = std::mem::take(&mut old.build_deps);
        scan.aur_only = std::mem::take(&mut old.aur_only);
        scan.profile_dir_sizes = std::mem::take(&mut old.profile_dir_sizes);
        scan.cached_archives = old.cached_archives.take();
        scan.pacman_estimate = old.pacman_estimate.take();
        scan.npm_prefix = old.npm_prefix.take();
        if scan.cache_sizes == Default::default() {
            scan.cache_sizes = std::mem::take(&mut old.cache_sizes);
        }
        self.apply_scan(scan);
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

    /// Every source has numbers, this scan's or the last one's: enough to
    /// look at, not to act on ([`Self::scan_settled`]).
    pub fn whole(&self) -> bool {
        self.whole
    }

    /// Swap in a fresh scan (after a refresh), keeping cursors valid.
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
        self.whole = true;
        self.apply_scan(scan);
    }

    pub(super) fn apply_scan(&mut self, scan: ScanResult) {
        // What is open stays on the thing it was opened for, wherever that is
        // in the new list, and closes when it is gone.
        let pkg = self
            .selected_package()
            .filter(|_| {
                self.screen == Screen::Packages && self.pkg_cursor > 0 || self.why_scroll.is_some()
            })
            .cloned();
        let orphan = self.selected_orphan().map(str::to_owned);
        let overlap = self.selected_overlap().cloned();
        let shadow = self.selected_shadow().map(|s| s.bin.clone());
        self.history.take();
        self.graph = DepGraph::build(&scan);
        (self.orphans, self.build_only) = orphans_of(&self.graph, &scan, &self.opts.orphan_ignore);
        match self.orphans.iter().position(|o| Some(o) == orphan.as_ref()) {
            Some(at) => self.cleanup_cursor = at,
            None => {
                self.cleanup_cursor = self
                    .cleanup_cursor
                    .min(self.orphans.len().saturating_sub(1));
                self.cleanup_why = false;
            }
        }
        self.overlaps = derive_overlaps(&scan, &self.opts);
        let previous = self.dash_source().map(|s| s.id.clone());
        self.scan = scan;
        let at = overlap.and_then(|old| self.overlaps.iter().position(|o| o.same(&old)));
        if at.is_none() {
            self.overlap_migrate = false;
            self.migrate_direction = None;
        }
        self.overlap_cursor = at
            .or(shadow.and_then(|bin| {
                let at = self.scan.shadows.iter().position(|s| s.bin == bin)?;
                Some(self.overlaps.len() + at)
            }))
            .unwrap_or(self.overlap_cursor)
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
        self.check_failed = false;
        if let Some(old) = pkg {
            let id = |p: &Package| {
                (
                    p.source_id.clone(),
                    p.name.clone(),
                    p.installation.clone(),
                    p.flatpak_ref.clone(),
                )
            };
            let old = id(&old);
            match self.visible_packages().iter().position(|p| id(p) == old) {
                Some(at) => self.pkg_cursor = at,
                None => self.why_scroll = None,
            }
        }
        self.clamp_pkg_cursor();
    }

    /// The last check gave up. Nothing may act on what it left behind.
    pub fn check_failed(&self) -> bool {
        self.check_failed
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
        self.check_failed = true;
        self.scanning = false;
        self.scan_started = None;
    }

    pub fn set_scanning(&mut self, scanning: bool) {
        self.scanning = scanning;
        self.phases.clear();
        if scanning && self.whole {
            self.carried = self.scan.sources.iter().map(|s| s.id.clone()).collect();
        }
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
    pub(super) fn last_read(&self) -> usize {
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
}
