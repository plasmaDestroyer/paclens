use super::*;

impl App {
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

    pub fn exec(&self) -> Option<&ExecView> {
        self.exec.as_ref()
    }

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

    /// Keys for the tool, when it is a pager.
    pub fn scroll_exec(&mut self, delta: i16) -> Option<Vec<u8>> {
        self.exec.as_mut()?.scroll(delta)
    }

    /// Full auto answers updates only.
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

    pub fn take_exec_report(&mut self) -> Option<ExecutionReport> {
        self.exec.take().and_then(|v| v.done)
    }

    /// An ignored source's failure is named but does not turn the outcome red.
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
        // A retry is the plan narrowed: `u` stays the only key that runs anything.
        let executed = report.executed();
        // A cancelled run changed nothing: a cancelled retry must not turn pacman back on.
        if executed > 0
            && !report.steps.iter().any(|s| {
                s.source_id.as_str() == "pre-hook"
                    && s.status != crate::executor::StepStatus::Succeeded
            })
        {
            self.retry.clear();
            for s in &report.steps {
                // Held back behind a failed pacman: retry both, or `u` would quietly leave aur out.
                let failed = match &s.status {
                    crate::executor::StepStatus::Failed { .. } => !update.ignores(&s.source_id),
                    // Skipped for a reason is retried too, or aur could run alone.
                    crate::executor::StepStatus::Skipped { reason } => reason != "cancelled",
                    _ => false,
                };
                if failed && !self.retry.contains(&s.source_id) {
                    self.retry.push(s.source_id.clone());
                }
            }
            // A held step brings back every earlier unfinished one, even when pacman's
            // status was lost and reads "cancelled".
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

    /// Offers the retry only while `u` would run exactly the failed sources.
    pub fn last_run(&self) -> Option<(String, bool)> {
        let (outcome, failed) = self.last_run.as_ref()?;
        let plan: Vec<SourceId> = self
            .update_plan()
            .steps
            .into_iter()
            .filter(|s| s.kind == crate::model::ActionKind::Update)
            .map(|s| s.source_id)
            .collect();
        // During a run `u` shows it, and during a scan it waits.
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
