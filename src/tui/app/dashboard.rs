use super::*;

impl App {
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
    pub(super) fn updates_pane_rows(&self) -> usize {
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

    pub(super) fn select_next(&mut self) {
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

    pub(super) fn select_prev(&mut self) {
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
}
