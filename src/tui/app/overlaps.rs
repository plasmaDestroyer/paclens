use super::*;

impl App {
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
}
