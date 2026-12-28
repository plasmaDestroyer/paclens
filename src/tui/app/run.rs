use super::*;

impl App {
    // --- console in the background ---
    /// Is a run going on behind the screens?
    pub fn ignores_failure(&self, id: &SourceId) -> bool {
        self.opts.update.ignores(id)
    }

    pub fn hold_console(&self) -> bool {
        self.opts.hold_console
    }

    pub fn exec_hidden(&self) -> bool {
        self.exec.is_some() && self.exec_hidden
    }

    pub fn hide_exec(&mut self) {
        self.exec_hidden = true;
        self.screen = Screen::Dashboard;
    }

    pub fn show_exec(&mut self) {
        self.exec_hidden = false;
    }

    // --- inline execution console ---
    pub fn exec(&self) -> Option<&ExecView> {
        self.exec.as_ref()
    }

    /// Open the console with a vt100 screen matching the pty size.
    pub fn start_exec(&mut self, rows: u16, cols: u16, kind: ExecKind) {
        self.restart_ready = false;
        self.review_pending = false;
        self.review_later = false;
        self.moved_on = false;
        self.exec_hidden = false;
        self.exec_kind = kind;
        self.exec = Some(ExecView::new(rows, cols));
    }

    pub fn toggle_terminal(&mut self) {
        let Some(view) = &mut self.exec else { return };
        let Some(d) = &mut view.dashboard else { return };
        view.parser.screen_mut().set_scrollback(0);
        d.opened = false;
        // A dismissed pager must not immediately take the terminal back.
        d.focus = if d.focus == Focus::Terminal {
            d.asking.unwrap_or(Focus::Watch)
        } else {
            Focus::Terminal
        };
    }

    /// See [`ExecView::prime`].
    pub fn prime(&mut self, ready: bool) {
        if let Some(view) = &mut self.exec {
            view.prime(ready);
        }
    }

    pub fn dashboard_mut(&mut self) -> Option<&mut Dashboard> {
        self.exec.as_mut()?.dashboard.as_mut()
    }

    pub fn start_update(&mut self, rows: u16, cols: u16, plan: &ActionPlan, kind: ExecKind) {
        let dashboard = Dashboard::new(plan, self.scan(), cols, self.privilege_tool());
        self.start_exec(rows, cols, kind);
        if let Some(view) = &mut self.exec {
            view.dashboard = Some(dashboard);
        }
    }

    pub fn exec_kind(&self) -> ExecKind {
        self.exec_kind
    }

    pub fn exec_progress(&mut self, exited: usize, total: usize) {
        if let Some(view) = &mut self.exec {
            // The shell can still be draining output after the last exit.
            view.progress = (exited < total).then_some((exited, total));
        }
    }

    /// Feed a chunk of raw pty output into the console's screen.
    pub fn exec_feed(&mut self, bytes: &[u8]) {
        if let Some(view) = &mut self.exec {
            view.feed(bytes);
        }
    }

    pub fn manual_input(&mut self) {
        if let Some(view) = &mut self.exec {
            view.manual_input();
        }
    }

    /// See [`ExecView::scroll`]: keys for the tool, when it is a pager.
    pub fn scroll_exec(&mut self, delta: i16) -> Option<Vec<u8>> {
        self.exec.as_mut()?.scroll(delta)
    }

    /// See [`ExecView::check_prompt`]. Full auto answers updates only.
    pub fn check_prompt(&mut self, now: std::time::Instant) -> Option<&'static str> {
        let auto = self.auto && self.exec_kind == ExecKind::Update;
        self.exec.as_mut()?.check_prompt(now, auto)
    }

    pub fn leave_prompt(&mut self) {
        if let Some(view) = &mut self.exec {
            view.leave_prompt();
        }
    }

    pub fn should_notify(&mut self, now: std::time::Instant) -> bool {
        self.auto && self.exec.as_mut().is_some_and(|v| v.should_notify(now))
    }

    pub fn exec_finish(&mut self, report: ExecutionReport) {
        if let Some(view) = &mut self.exec {
            view.finish(report);
        }
    }

    pub fn exec_is_done(&self) -> bool {
        self.exec.as_ref().is_some_and(|v| v.done.is_some())
    }

    /// Close the console; hand back the final report.
    pub fn take_exec_report(&mut self) -> Option<ExecutionReport> {
        self.exec.take().and_then(|v| v.done)
    }

    /// After the console is dismissed: back to the dashboard with a one-line
    /// summary flash (the result view died with the confirm modal — user
    /// decision 2026-07-08).
    /// After the console is dismissed: back to the dashboard, with the run's
    /// outcome kept in the attention pane until the next run — a flash would
    /// be gone at the next key press (#21).
    /// An ignored source's failure is named, marked, and does not turn the
    /// outcome red (#23).
    pub fn finish_update(
        &mut self,
        report: &ExecutionReport,
        update: &crate::config::schema::Update,
    ) {
        if !self.exec_hidden {
            self.screen = Screen::Dashboard;
        }
        let mut packages = report
            .steps
            .iter()
            .filter(|s| !matches!(s.source_id.as_str(), "pre-hook" | "post-hook"))
            .peekable();
        self.review_pending = self.opts.after_update
            && packages.peek().is_some()
            && packages.all(|s| s.status == crate::executor::StepStatus::Succeeded);
        let failed: Vec<String> = report
            .steps
            .iter()
            .filter_map(|s| match &s.status {
                crate::executor::StepStatus::Failed { .. } => {
                    Some(if update.ignores(&s.source_id) {
                        format!("{} (ignored) failed", s.label)
                    } else {
                        format!("{} failed", s.label)
                    })
                }
                status if status.missing_privilege_tool() => {
                    Some(format!("{} could not run", s.label))
                }
                _ => None,
            })
            .collect();
        // ponytail: retry is the plan narrowed, not a key — `u` stays the
        // only key that runs anything (design §13, 2026-11-21 #22).
        let executed = report.executed();
        // A cancelled run changed nothing, so the plan stays as it was: a
        // cancelled retry must not turn pacman back on.
        if executed > 0
            && !report.steps.iter().any(|s| {
                s.source_id.as_str() == "pre-hook"
                    && s.status != crate::executor::StepStatus::Succeeded
            })
        {
            self.retry.clear();
            for s in &report.steps {
                // A step held back behind a failed pacman (#85) is retried with
                // it, or `u` would rerun pacman and quietly leave aur out.
                let failed = match &s.status {
                    crate::executor::StepStatus::Failed { .. } => !update.ignores(&s.source_id),
                    // Skipped for a reason (no privilege tool) is retried too,
                    // or aur could be retried alone; only a step the run never
                    // reached stays off.
                    crate::executor::StepStatus::Skipped { reason } => reason != "cancelled",
                    _ => false,
                };
                if failed && !self.retry.contains(&s.source_id) {
                    self.retry.push(s.source_id.clone());
                }
            }
            // A step held back (#85) brings every earlier step that did not
            // succeed with it. If pacman's status was lost and reads
            // "cancelled", retry the original pacman step with the helper.
            if let Some(held) = report.steps.iter().position(|s| {
                matches!(&s.status, crate::executor::StepStatus::Skipped { reason }
                    if reason == crate::executor::DB_NOT_FINISHED)
            }) {
                for s in &report.steps[..held] {
                    let unfinished = s.status != crate::executor::StepStatus::Succeeded;
                    if unfinished && !self.retry.contains(&s.source_id) {
                        self.retry.push(s.source_id.clone());
                    }
                }
            }
            // Only the failed sources stay on; a clean run turns every one on.
            for s in &self.scan.sources {
                let on = (self.retry.is_empty() || self.retry.contains(&s.id))
                    && !(s.id == SourceId::aur() && self.aur_notice.is_some());
                self.enabled.insert(s.id.clone(), on);
            }
        }
        self.last_run = Some(if !failed.is_empty() {
            (
                format!("{}{LOG_HINT}", failed.join(", ")),
                report.fatal(|id| update.ignores(id)) > 0,
            )
        } else if executed == 0 {
            ("cancelled — nothing ran".to_string(), false)
        } else {
            (format!("{executed} ok"), false)
        });
    }

    /// The last update's outcome, and whether anything in it failed. While
    /// `u` would run exactly the failed sources, it says so (#22); a toggle
    /// or a source gone from the plan drops the offer.
    pub fn last_run(&self) -> Option<(String, bool)> {
        let (outcome, failed) = self.last_run.as_ref()?;
        let plan: Vec<SourceId> = self
            .update_plan()
            .steps
            .into_iter()
            .filter(|s| s.kind == crate::model::ActionKind::Update)
            .map(|s| s.source_id)
            .collect();
        // While a run is behind the dashboard, `u` shows it instead.
        // While a scan runs, `u` waits for it, so it would retry nothing yet.
        let offer = self.exec.is_none()
            && self.scan_settled()
            && !self.retry.is_empty()
            && plan.iter().all(|id| self.retry.contains(id))
            && self.retry.iter().all(|id| plan.contains(id));
        let outcome = match offer {
            true => {
                let ids: Vec<&str> = self.retry.iter().map(|id| id.0.as_str()).collect();
                outcome.replacen(
                    LOG_HINT,
                    &format!(" · u retries {}{LOG_HINT}", ids.join(", ")),
                    1,
                )
            }
            false => outcome.clone(),
        };
        Some((outcome, *failed))
    }
}
