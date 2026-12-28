//! One TUI session: the event loop, what it lands from its workers, and what
//! each key does.

use super::*;
use crate::config::schema::Update;
use crate::model::ActionPlan;

/// The loop's state between frames.
pub(super) struct Session<'a> {
    app: App,
    config: &'a Config,
    config_path: Option<&'a Path>,
    rgb: bool,
    job: Option<ScanJob>,
    exec: Option<exec::ExecSession>,
    /// The machine as it was when the running update began.
    before: Option<scanner::Before>,
    /// The copy plan is rebuilt on confirmation with the timestamp we showed.
    copy_dir: Option<PathBuf>,
    /// `u` came before the check was over: show the commands once it is.
    want_update: bool,
}

/// What was on screen when a key was pressed. Only a plan drawn whole there
/// may run.
struct Seen {
    mode: InputMode,
    area: Rect,
    /// The terminal still has the size that was drawn.
    steady: bool,
    displayed: Option<ActionPlan>,
    armed: Option<ActionPlan>,
    key: &'static str,
    checking: Option<search::Check>,
    backup: Option<PathBuf>,
}

impl Seen {
    fn reviewed(&self, key: &str, plan: &ActionPlan) -> bool {
        self.key == key && self.displayed.as_ref() == Some(plan) && self.steady
    }
}

impl<'a> Session<'a> {
    pub(super) fn new(
        app: App,
        config: &'a Config,
        config_path: Option<&'a Path>,
        rgb: bool,
    ) -> Self {
        Session {
            app,
            config,
            config_path,
            rgb,
            job: None,
            exec: None,
            before: None,
            copy_dir: None,
            want_update: false,
        }
    }

    pub(super) fn run(&mut self, terminal: &mut DefaultTerminal) -> anyhow::Result<()> {
        let decorate =
            self.app.theme.glyphs == crate::glyphs::UNICODE && std::io::stdout().is_terminal();
        let mut title = RunTitle::default();
        loop {
            // A lock that appeared, went, or whose holder exited: "wait for it"
            // must not outlive the pacman that held it (#5).
            if let Some(lock) = scanner::recheck_db_lock(self.app.db_lock()) {
                self.app.set_db_lock(lock);
            }
            // Before the draw, so the counts on screen never trail the scan.
            self.land_scan();
            if let Ok(size) = terminal.size() {
                self.fit(Rect::from((Position::ORIGIN, size)));
            }
            let drawn_mode = self.app.input_mode();
            let mut displayed = None;
            let area = terminal
                .draw(|frame| displayed = draw::draw(frame, &self.app))
                .context("failed to draw the terminal frame")?
                .area;
            let steady = |t: &DefaultTerminal| t.size().ok() == Some(area.as_size());

            // The commands of an install were made: show them, or run them if
            // they are still the ones on screen.
            if let Some((made, run)) = self.app.search.as_mut().and_then(|v| v.checked()) {
                let shown = run
                    && steady(terminal)
                    && matches!(&made, Ok(m) if displayed.as_ref() == Some(&m.plan));
                self.land_install(made, shown, area);
                continue;
            }

            let executing = self.exec.is_some();
            self.land_exec(&mut |label| {
                if decorate {
                    let _ = title.set(&mut std::io::stdout(), label);
                }
            });
            if self.exec.is_none() {
                title.restore(&mut std::io::stdout());
            }

            let now = std::time::Instant::now();
            if let Some(asker) = self.app.check_prompt(now)
                && let Some(session) = &self.exec
            {
                session.say_yes(asker);
            }
            if self.app.should_notify(now) {
                crate::executor::full_auto::notify_waiting();
            }

            // A mode switch (especially passthrough) must be visible before
            // reading keys under its new rules.
            if self.app.input_mode() != drawn_mode || (executing && self.exec.is_none()) {
                continue;
            }
            // Input wakes poll immediately. Only a worker can change the screen
            // faster than the idle clock and lock check.
            let busy = self.job.is_some()
                || self.exec.is_some()
                || self.app.search.as_ref().is_some_and(|v| v.busy());
            let tick = Duration::from_millis(if busy { 30 } else { 1000 });
            if !event::poll(tick).context("failed to poll for terminal events")? {
                self.app.tick();
                continue;
            }
            // Resized since the last draw: show it before a key counts.
            if !steady(terminal) && terminal.size().is_ok() {
                continue;
            }
            let mode = self.app.input_mode();
            let Some(action) = read_action(mode, self.app.exec_is_done(), self.app.hold_console())?
            else {
                continue;
            };
            let steady = steady(terminal);
            // Not on screen as drawn: no scrolling, and only ^C goes to the tool.
            if (draw::too_small(area) || !steady)
                && (matches!(action, Action::Wheel(..)) || input::answers(&action))
            {
                continue;
            }
            // Scrolling is not a key press: what a key showed stays.
            if let Action::Wheel(delta, x, y) = action {
                if self.app.armed.is_none() {
                    self.wheel(mode, area, delta, x, y);
                }
                continue;
            }
            // A key press dismisses any flash; handlers set fresh ones below.
            // One that means nothing here leaves a queued `u` alone.
            if action != Action::Ignore || !self.want_update {
                self.app.clear_flash();
                self.want_update = false;
            }
            let seen = Seen {
                mode,
                area,
                steady,
                displayed,
                armed: self.app.armed.take(),
                key: std::mem::replace(&mut self.app.review_key, "u"),
                checking: self.app.search.as_mut().and_then(|v| v.check.take()),
                backup: self.copy_dir.take(),
            };
            if !matches!(
                action,
                Action::Ignore | Action::ExecKey(_) | Action::ExecDismiss | Action::HideExec
            ) {
                self.app.note_activity();
            }
            // Commands were on screen: any key but theirs only puts them away.
            if seen.armed.is_some()
                && !input::answers(&action)
                && input::reviews(&action) != Some(seen.key)
            {
                continue;
            }
            if action == Action::Quit && !self.app.exec_hidden() {
                return Ok(());
            }
            self.act(action, seen)?;
        }
    }

    /// Scan in the background; the data on screen stays usable.
    pub(super) fn scan(&mut self) {
        self.app.set_scanning(true);
        self.job = Some(spawn_scan(self.config.clone()));
    }

    /// Scan what a run left behind: now, or after the scan that is going. Two
    /// at once could store the older one last.
    fn rescan(&mut self) {
        match &mut self.job {
            Some(job) => job.again = true,
            None => self.scan(),
        }
    }

    /// Take in what the background scan has sent since the last frame.
    fn land_scan(&mut self) {
        while let Some(active) = &self.job {
            let again = active.again;
            match active.events.try_recv() {
                Ok(ScanEvent::Progress(scanner::Progress::Partial(scan))) => {
                    self.app.replace_scan_partial(*scan);
                    continue;
                }
                Ok(ScanEvent::Progress(scanner::Progress::Phase(id, phase))) => {
                    self.app.set_phase(id, phase);
                    continue;
                }
                Ok(ScanEvent::Done(result)) => match *result {
                    Ok(scan) => {
                        self.app.replace_scan(scan); // clears the scanning flag
                        if !again {
                            self.app.review_after_scan();
                        }
                        // After a run, too: a cancelled pacman can leave
                        // the lock behind (#5).
                        self.app.set_db_lock(scanner::probe_db_lock());
                    }
                    Err(err) => {
                        // The lanes that never reported still have not: their
                        // rows keep last scan's numbers and say so, rather
                        // than turning green on a scan that died.
                        self.app.fail_scan();
                        self.app.set_flash(format!("scan failed: {err:#}"));
                    }
                },
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.app.fail_scan();
                    self.app
                        .set_flash("scan worker vanished — press r to retry");
                }
            }
            self.job = None;
            if again {
                self.scan();
            } else if std::mem::take(&mut self.want_update)
                && !self.app.check_failed()
                && self.app.input_mode() == InputMode::Dashboard
            {
                self.app.clear_flash();
                self.update(None);
            }
        }
    }

    /// What only the loop may change before a draw: scroll limits come from
    /// the size, and the render side never mutates.
    fn fit(&mut self, area: Rect) {
        let app = &mut self.app;
        if app.screen() == app::Screen::Packages {
            app.set_pkg_viewport(draw::pkg_body_rows(app, area));
        }
        if app.attention_scroll > 0 {
            app.attention_scroll = app.attention_scroll.min(draw::attention_limit(area, app));
        }
        // Yield immediately when a worker opens a real prompt during preview.
        if app.picker.is_some()
            && matches!(
                app.underlying_mode(),
                InputMode::Live(Focus::Password | Focus::Proceed | Focus::Ask | Focus::Terminal)
                    | InputMode::Exec
            )
            && let Some(mut picker) = app.picker.take()
        {
            picker.handle(input::ThemeKey::Cancel, &mut app.theme, None);
        }
        // Before the draw: a key only ever acts on results that were shown.
        if let Some(view) = &mut app.search {
            view.land();
        }
    }

    fn land_install(
        &mut self,
        made: anyhow::Result<crate::cli::install::Prepared>,
        shown: bool,
        area: Rect,
    ) {
        self.app.armed = None;
        // Another screen came over it: ask again there.
        if self.app.input_mode() != InputMode::Search {
            return;
        }
        let made = match made {
            Ok(made) => made,
            Err(why) => return self.app.set_flash(format!("{why:#}")),
        };
        if self.blocked(&made.plan) {
            return;
        }
        if !shown {
            self.app.review_key = "i";
            self.app.armed = Some(made.plan);
            if let Some(view) = &mut self.app.search {
                view.pending = made.pending;
            }
            return;
        }
        self.before = made.upgrade.then(scanner::Before::now);
        let update = Update {
            // What needs no sudo gets a session of its own, where the
            // password is not remembered.
            parallel: true,
            ..self.app.opts.update.for_removal()
        };
        self.start(made.plan, app::ExecKind::Install, update, area);
    }

    /// Take in what the running console has sent.
    fn land_exec(&mut self, title: &mut dyn FnMut(&str)) {
        let app = &mut self.app;
        while let Some(session) = &self.exec {
            match session.events.try_recv() {
                Ok(exec::ExecEvent::Prime(ready)) => app.prime(ready),
                Ok(exec::ExecEvent::Status(status, tails)) => {
                    if let Some(d) = app.dashboard_mut() {
                        d.status(&status, tails)
                    }
                }
                Ok(exec::ExecEvent::Pacman(bytes)) => {
                    if let Some(d) = app.dashboard_mut() {
                        d.feed(&bytes)
                    }
                }
                Ok(exec::ExecEvent::Step(label)) => title(&label),
                Ok(exec::ExecEvent::Progress { exited, total }) => app.exec_progress(exited, total),
                Ok(exec::ExecEvent::Unanswered) => app.leave_prompt(),
                Ok(exec::ExecEvent::Bytes(bytes)) => app.exec_feed(&bytes),
                Ok(exec::ExecEvent::Done(report)) => {
                    let plain = app.exec().is_some_and(|v| v.dashboard.is_none());
                    if plain {
                        app.exec_feed(b"\r\n\x1b[2mdone\x1b[0m\r\n");
                    }
                    let nothing_ran = report.executed() == 0;
                    // Capture the tool's error before appending our own notices.
                    app.exec_finish(report);
                    if let Some(before) = self.before.take()
                        && before.packages_changed()
                    {
                        let update = app.opts.update.clone();
                        after_update(app, &before, &update);
                    }
                    self.exec = None;
                    // Hidden: nobody is looking at the console to dismiss it,
                    // so the run lands on its own. Sudo's rejection and lockout
                    // stay visible on the dashboard.
                    if app.exec_hidden() || (nothing_ran && plain) {
                        self.finish_exec();
                    }
                    break;
                }
                Ok(exec::ExecEvent::Failed(err)) => {
                    app.take_exec_report();
                    app.set_flash(format!("update failed: {err}"));
                    self.exec = None;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => self.exec = None,
            }
        }
    }

    fn wheel(&mut self, mode: InputMode, area: Rect, delta: i16, x: u16, y: u16) {
        let app = &mut self.app;
        match mode {
            InputMode::Live(Focus::Watch | Focus::Password | Focus::Proceed) => {
                let rows = draw::plan_rows(area, app);
                if let Some(d) = app.dashboard_mut() {
                    d.scroll(delta * 3, rows);
                }
            }
            InputMode::Live(_) | InputMode::Exec => {
                if let (Some(keys), Some(session)) = (app.scroll_exec(delta * 3), &self.exec) {
                    session.forward(keys);
                }
            }
            InputMode::LogView => app.log_scroll(i64::from(delta) * 3),
            InputMode::Prompt => scroll_prompt(app, area, delta * 3),
            InputMode::Why => scroll_why(app, area, delta * 3),
            InputMode::Themes
            | InputMode::Help
            | InputMode::AutoWarning
            | InputMode::AutoSettings => {}
            InputMode::Restart => {
                if let Some(view) = &mut app.restart {
                    view.move_by(delta);
                }
            }
            _ => app.wheel(draw::dash_pane_at(area, app, x, y), delta),
        }
    }

    /// Nothing is removed, cleaned or copied on numbers a running scan is
    /// about to replace, or a failed one left behind.
    fn unsettled(&mut self) -> bool {
        let why = if !self.app.scan_settled() {
            "still checking - try again when it is done"
        } else if self.app.check_failed() {
            "the last check failed - r on the dashboard tries again"
        } else {
            return false;
        };
        self.app.set_flash(why);
        true
    }

    /// Why `plan` cannot start now, said on screen.
    fn blocked(&mut self, plan: &ActionPlan) -> bool {
        let tool = self.app.privilege_tool();
        if plan.requires_sudo() && tool.is_none() {
            self.app
                .set_flash("no privilege tool found (sudo/doas/pkexec)");
            return true;
        }
        self.locked(plan)
    }

    /// Another pacman holds the database: said before pacman fails on it with
    /// a terse error (#5).
    fn locked(&mut self, plan: &ActionPlan) -> bool {
        self.app.set_db_lock(scanner::probe_db_lock());
        let lock = self.app.db_lock();
        if !lock.blocks(plan) {
            return false;
        }
        let why = lock.explain(self.app.privilege_tool());
        if let Some(why) = why {
            self.app.set_flash(why);
        }
        true
    }

    /// Run a reviewed plan on the console.
    fn start(&mut self, plan: ActionPlan, kind: app::ExecKind, update: Update, area: Rect) {
        let (rows, cols) = draw::exec_pty_size(area.width, area.height);
        match kind {
            app::ExecKind::Update | app::ExecKind::Install => {
                self.app.start_update(rows, cols, &plan, kind)
            }
            _ => self.app.start_exec(rows, cols, kind),
        }
        // Migration's copy steps never escalate, so they get no tool.
        let tool = self
            .app
            .privilege_tool()
            .filter(|_| kind != app::ExecKind::Migrate);
        self.exec = Some(exec::start(
            plan,
            tool.map(String::from),
            (rows, cols),
            None,
            update,
        ));
    }

    fn runner(&self) -> SystemCommandRunner {
        SystemCommandRunner::new(self.config.scan.provider_timeout_secs)
    }

    fn act(&mut self, action: Action, seen: Seen) -> anyhow::Result<()> {
        let (mode, area) = (seen.mode, seen.area);
        match action {
            // Quitting would kill a run going on in the background.
            Action::Quit if self.app.exec_hidden() => {
                self.app.set_flash("an update is running — u to show it");
            }
            Action::Quit => {}
            Action::Next | Action::Prev
                if mode == InputMode::Packages && self.app.preview_scroll.is_some() =>
            {
                self.app.preview_scroll = self.app.preview_scroll.map(|top| {
                    top.saturating_add_signed(if action == Action::Next { 1 } else { -1 })
                });
            }
            Action::Next | Action::Prev
                if mode == InputMode::Overlaps
                    && self.app.is_migrate_open()
                    && !self.app.is_removal_armed() =>
            {
                self.app.migration_scroll = self
                    .app
                    .migration_scroll
                    .saturating_add_signed(if action == Action::Next { 1 } else { -1 });
            }
            Action::Next => {
                if self.app.log_view().is_some() {
                    self.app.log_scroll(1);
                } else {
                    self.app.on_next();
                }
            }
            Action::Prev => {
                if self.app.log_view().is_some() {
                    self.app.log_scroll(-1);
                } else {
                    self.app.on_prev();
                }
            }
            Action::Refresh => {
                // Background re-scan; the dashboard shows the spinner while
                // the current data stays interactive.
                if self.job.is_none() && !self.app.exec_hidden() {
                    self.scan();
                }
            }
            // The package list needs only what is installed, which lands
            // long before any update check comes back.
            Action::OpenPackages => match self.app.dash_source().map(|s| s.id.clone()) {
                // A source that has reported can be opened while the others
                // are still out — its own list is complete.
                Some(id) if self.app.whole() || self.app.source_counted(&id) => {
                    self.app.open_packages()
                }
                Some(id) => self.app.set_flash(format!("still counting {id}…")),
                None => {}
            },
            // These read across every source: half a machine is a wrong
            // answer, last scan's whole one is only an old one.
            Action::OpenOverlaps if self.app.whole() => self.app.open_overlaps(),
            Action::OpenStorage if self.app.whole() => self.app.open_storage(),
            Action::NextFinding => self.app.next_finding(),
            Action::OpenCleanup if self.app.whole() => self.app.open_cleanup(),
            Action::OpenOverlaps | Action::OpenStorage | Action::OpenCleanup => self
                .app
                .set_flash("first scan still running - this needs every package"),
            Action::OpenHistory => self.app.open_history(),
            Action::OpenRestart if self.app.exec_hidden() => {
                self.app
                    .set_flash("an update is running - restart services after it");
            }
            Action::OpenRestart if self.app.exec_is_done() && !self.app.restart_ready => {
                self.finish_exec()
            }
            Action::OpenRestart => self.open_restart(),
            Action::Pick(input::Pick::Close) => self.app.restart = None,
            Action::Pick(input::Pick::Run) => self.restart_picked(seen),
            Action::Pick(pick) => {
                if let Some(view) = &mut self.app.restart {
                    match pick {
                        input::Pick::Move(delta) => view.move_by(delta),
                        input::Pick::Toggle => view.toggle(),
                        _ => view.toggle_all(),
                    }
                }
            }
            // The commands were on screen: back to the results.
            Action::Back if self.app.screen() == app::Screen::Search && seen.checking.is_some() => {
            }
            Action::Back => match self.app.screen() {
                app::Screen::Search => self.app.close_search(),
                app::Screen::Dashboard => self.app.focus_sources(),
                app::Screen::Overlaps => self.app.close_overlaps(),
                app::Screen::Storage => self.app.back_storage(),
                app::Screen::Cleanup => self.app.back_cleanup(),
                app::Screen::History => self.app.back_history(),
                _ => self.app.back_packages(),
            },
            Action::NextPage => {
                if self.app.log_view().is_some() {
                    self.app.log_scroll(20);
                } else {
                    match self.app.screen() {
                        app::Screen::Search => self.app.search_move(20),
                        _ => self.app.pkg_move(20),
                    }
                }
            }
            Action::PrevPage => {
                if self.app.log_view().is_some() {
                    self.app.log_scroll(-20);
                } else {
                    match self.app.screen() {
                        app::Screen::Search => self.app.search_move(-20),
                        _ => self.app.pkg_move(-20),
                    }
                }
            }
            Action::OpenSearch => {
                let (runner, config) = (self.runner(), self.config);
                self.app
                    .open_search(|| crate::cli::install::sources(&runner, config));
            }
            Action::FilterChar(_)
            | Action::FilterBackspace
            | Action::FilterAccept
            | Action::FilterCancel
                if mode == InputMode::SearchField =>
            {
                let timeout = self.config.scan.provider_timeout_secs;
                if let Some(view) = &mut self.app.search
                    && view.edit(action, move || SystemCommandRunner::new(timeout))
                {
                    self.app.close_search();
                }
            }
            Action::Mark => {
                if let Some(why) = self.app.search.as_mut().and_then(|v| v.mark()) {
                    self.app.set_flash(why);
                }
            }
            Action::Install if self.app.exec_hidden() => {
                self.app
                    .set_flash("an update is running — u on the dashboard to show it");
            }
            Action::Install => self.install(seen),
            Action::StartFilter => self.app.start_filter(),
            Action::CycleSort => self.app.cycle_sort(),
            Action::ToggleHold => self.app.toggle_hold(),
            // The first press shows the command, the second runs it. Any
            // other key in between forgets it.
            Action::Rebuild | Action::Remove | Action::CleanPacman | Action::CleanAur
                if self.app.exec_hidden() =>
            {
                self.app
                    .set_flash("an update is running — u on the dashboard to show it");
            }
            Action::Rebuild | Action::Remove | Action::CleanPacman | Action::CleanAur => {
                self.run_one(action, seen)
            }
            Action::ToggleWhy => self.app.toggle_why(),
            Action::ScrollWhy(delta) => scroll_why(&mut self.app, area, delta),
            Action::ScrollExec(delta) => {
                if let (Some(keys), Some(session)) = (self.app.scroll_exec(delta), &self.exec) {
                    session.forward(keys);
                }
            }
            Action::FlipDirection => self.app.flip_migrate_direction(),
            Action::FilterChar(c) => self.app.filter_push(c),
            Action::FilterBackspace => self.app.filter_pop(),
            Action::FilterAccept => self.app.filter_accept(),
            Action::FilterCancel => self.app.filter_cancel(),
            // A source that has reported can be toggled: its own count is
            // final, whatever the other lanes are still doing.
            Action::Toggle => match self.app.dash_source().map(|s| s.id.clone()) {
                Some(id) if self.app.whole() || self.app.source_counted(&id) => {
                    self.app.toggle_selected()
                }
                Some(id) => self.app.set_flash(format!("still counting {id}…")),
                None => {}
            },
            Action::Execute if self.app.exec_hidden() => self.app.show_exec(),
            Action::Execute => self.update(Some(seen)),
            Action::RunMigration | Action::RemoveSource if self.app.exec_hidden() => {
                self.app.set_flash("an update is running - u to show it")
            }
            Action::RunMigration => self.migrate(seen),
            Action::RemoveSource => self.remove_source(seen),
            Action::FocusLeft => self.app.focus_left(),
            Action::FocusRight => self.app.focus_right(),
            Action::ToggleTerminal => self.app.toggle_terminal(),
            Action::ScrollPlan(n) => {
                let rows = draw::plan_rows(area, &self.app);
                if let Some(d) = self.app.dashboard_mut() {
                    d.scroll(n, rows)
                }
            }
            Action::PasswordKey(key) => {
                if let (Some(session), Some(bytes)) = (&self.exec, input::encode_key(key)) {
                    if let Some(d) = self.app.dashboard_mut() {
                        d.count_hidden(key);
                    }
                    if key.code == event::KeyCode::Enter {
                        self.app.manual_input();
                        if let Some(d) = self.app.dashboard_mut() {
                            d.answered();
                        }
                    }
                    session.secret(bytes);
                }
            }
            Action::AnswerKey(key) => {
                if let (Some(session), Some(bytes)) = (&self.exec, input::encode_key(key)) {
                    self.app.manual_input();
                    session.proceed(bytes);
                }
            }
            Action::ExecKey(key) => {
                if let (Some(session), Some(bytes)) = (&self.exec, input::encode_key(key)) {
                    if let Some(d) = self.app.dashboard_mut() {
                        d.count_hidden(key);
                    }
                    self.app.manual_input();
                    session.forward(bytes);
                }
            }
            Action::ExecDismiss => self.finish_exec(),
            Action::HideExec => self.app.hide_exec(),
            Action::CloseLog => self.app.close_log(),
            Action::ToggleHelp => self.app.toggle_help(),
            Action::OpenThemes => {
                self.app.picker = Some(theme::Picker::open(
                    &self.app.theme,
                    self.rgb,
                    self.config.general.color_theme(),
                ))
            }
            Action::Theme(key) => {
                if let Some(picker) = self.app.picker.as_mut()
                    && picker.handle(key, &mut self.app.theme, self.config_path)
                {
                    self.app.picker = None;
                }
            }
            Action::OpenAuto => self.app.open_auto(),
            Action::Auto(input::AutoKey::Save) => {
                let saved = self
                    .config_path
                    .context("no config path")
                    .and_then(|path| crate::config::save(path, &self.app.auto_settings()));
                self.app.set_flash(match saved {
                    Ok(0) => "nothing to save".into(),
                    Ok(_) => "saved, also for paclens update".to_string(),
                    Err(err) => format!("not saved: {err:#}"),
                });
            }
            Action::Auto(key) => self.app.auto_key(key),
            Action::AutoWarning(yes) => self
                .app
                .answer_auto_warning(yes && draw::auto_warning_fits(area)),
            Action::OpenLog => match UpdateLog::latest_path() {
                Some(path) => match std::fs::read_to_string(&path) {
                    Ok(text) => self.app.open_log(text),
                    Err(err) => self.app.set_flash(format!("could not read the log: {err}")),
                },
                None => self
                    .app
                    .set_flash("no update log yet — nothing has been executed"),
            },
            Action::OpenPrompt => match crate::cli::transcript::prompt(Some(self.app.scan())) {
                Ok(Some(text)) => {
                    self.app.prompt = Some(app::PromptView {
                        text,
                        top: 0,
                        copied: false,
                    })
                }
                Ok(None) => self
                    .app
                    .set_flash("the last run did not fail — nothing to ask about"),
                Err(err) => self.app.set_flash(format!("no prompt: {err:#}")),
            },
            Action::ScrollPrompt(delta) => scroll_prompt(&mut self.app, area, delta),
            Action::CopyPrompt => {
                if let Some(view) = &mut self.app.prompt {
                    copy(&mut std::io::stdout(), &view.text)?;
                    view.copied = true;
                }
            }
            Action::ClosePrompt => self.app.prompt = None,
            Action::ResizePane(delta) => self.app.resize_pane(delta),
            Action::Ignore | Action::Wheel(..) => {}
        }
        Ok(())
    }

    fn open_restart(&mut self) {
        self.finish_exec();
        let (units, kept) = scanner::restartable_units();
        let system = self.app.privilege_tool().is_some()
            && crate::providers::binary_on_path("checkservices");
        if units.is_empty() && !system {
            self.app.set_flash("no stale services of yours");
        } else {
            self.app.restart = Some(app::RestartView::new(units, kept, system));
        }
    }

    /// Only the commands on screen, and only when all of them are.
    fn restart_picked(&mut self, seen: Seen) {
        let Some(plan) = self.app.restart.as_ref().map(app::RestartView::plan) else {
            return;
        };
        if !plan.is_empty() && seen.steady && draw::restart_fits(seen.area, &self.app) {
            self.app.restart = None;
            let update = self.app.opts.update.for_removal();
            self.start(plan, app::ExecKind::Restart, update, seen.area);
        }
    }

    /// The first press shows the commands, the second runs them. They are made
    /// anew each time: only what was shown whole runs.
    fn install(&mut self, seen: Seen) {
        let run = seen
            .armed
            .as_ref()
            .is_some_and(|plan| seen.reviewed("i", plan));
        let update = self.app.opts.update.clone();
        let tool = self.app.privilege_tool().map(String::from);
        let timeout = self.config.scan.provider_timeout_secs;
        let Some(view) = &mut self.app.search else {
            return;
        };
        let started = match seen.checking {
            // Pressed again while it looks: once is enough.
            Some(check) => {
                view.check = Some(check);
                true
            }
            None => view.prepare(move || SystemCommandRunner::new(timeout), update, tool, run),
        };
        if started {
            self.app.armed = seen.armed;
            self.app.review_key = seen.key;
        } else {
            self.app.set_flash("nothing here to install");
        }
    }

    /// One package or one cache. The first press shows the command, the second
    /// runs it. Any other key in between forgets it.
    fn run_one(&mut self, action: Action, seen: Seen) {
        if self.unsettled() {
            return;
        }
        let app = &self.app;
        let (key, kind, plan) = match action {
            Action::Remove => ("R", app::ExecKind::Remove, app.remove_plan()),
            Action::CleanPacman => ("p", app::ExecKind::Clean, app.clean_pacman_plan()),
            Action::CleanAur => ("a", app::ExecKind::Clean, app.clean_aur_plan()),
            _ => (
                "b",
                app::ExecKind::Rebuild,
                app.rebuild_plan()
                    .ok_or_else(|| "only an AUR package can be rebuilt, with a helper".into()),
            ),
        };
        let running = plan.as_ref().ok().and_then(|p| {
            let step = p.steps.first().filter(|_| kind == app::ExecKind::Remove)?;
            // Flatpak apps are not in pacman's file lists.
            let name = step.targets.first().filter(|_| step.pacman_db)?;
            scanner::in_use(&self.runner(), name)
        });
        let plan = match running.map_or(plan, Err) {
            Ok(plan) => plan,
            Err(why) => return self.app.set_flash(why),
        };
        if plan.requires_sudo() && self.app.privilege_tool().is_none() {
            self.app
                .set_flash("no privilege tool found (sudo/doas/pkexec)");
        } else if !seen.reviewed(key, &plan) {
            self.app.review_key = key;
            self.app.armed = Some(plan);
        } else if !self.locked(&plan) {
            let update = self.app.opts.update.for_removal();
            self.start(plan, kind, update, seen.area);
        }
    }

    /// The first `u` shows the commands, the second runs them (2026-12-24);
    /// pacman and sudo prompt for themselves inside the console. Only the
    /// exact plan drawn whole on this frame runs: a changed one is shown
    /// again. `None`: asked for earlier, so it can only show them.
    fn update(&mut self, seen: Option<Seen>) {
        if !self.app.scan_settled() {
            // A plan built from half a scan is a plan for a machine that does
            // not exist (design §3).
            self.want_update = true;
            self.app
                .set_flash("still checking - the commands open when it is done");
            return;
        }
        if self.unsettled() {
            return;
        }
        let plan = self.app.update_plan();
        let shown = seen.as_ref().is_some_and(|s| s.reviewed("u", &plan));
        if !shown
            && seen
                .as_ref()
                .is_some_and(|s| s.armed.as_ref() == Some(&plan))
        {
            self.app
                .set_flash("the commands do not fit - enlarge or deselect sources");
            return;
        }
        if let Err(reason) = preflight(&self.runner(), &plan) {
            return self.app.set_flash(reason);
        }
        if plan.is_empty() {
            self.app.set_flash("nothing selected to update");
        } else if executor::executable_steps(&plan, self.app.privilege_tool()) == 0 {
            self.app
                .set_flash("no privilege tool found (sudo/doas/pkexec) — cannot update");
        } else if self.locked(&plan) {
        } else if let Some(seen) = seen.filter(|_| shown) {
            let mut update = self.app.opts.update.clone();
            // A second password prompt would strand a hands-free run.
            update.sudo_loop |= self.app.auto();
            self.before = Some(scanner::Before::now());
            self.start(plan, app::ExecKind::Update, update, seen.area);
        } else {
            self.app.armed = Some(plan);
        }
    }

    fn migrate(&mut self, seen: Seen) {
        if !self.app.is_migrate_open() {
            return self
                .app
                .set_flash("open the migration report first (enter)");
        }
        if self.unsettled() {
            return;
        }
        let home = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf());
        let (Some(report), Some(home), Some(c)) = (
            self.app.migration_report(),
            home,
            self.app.selected_overlap(),
        ) else {
            return;
        };
        let backup = seen
            .backup
            .clone()
            .unwrap_or_else(|| planner::migration_backup_dir(&home, c));
        let plan = planner::plan_migration(&report, c, &home, &backup);
        if plan.is_empty() {
            return self
                .app
                .set_flash("nothing to copy — the source side has no data");
        }
        let removal = self.app.removal_after(&report, c);
        let candidate = c.clone();
        if !seen.reviewed("x", &plan) {
            self.copy_dir = Some(backup);
            self.app.review_key = "x";
            self.app.armed = Some(plan);
            return;
        }
        self.app
            .stage_removal(Some(removal.map(|_| app::StagedRemoval {
                backup:
                    planner::migration_has_backup(&report).then(|| backup.display().to_string()),
                report,
                candidate,
            })));
        self.start(plan, app::ExecKind::Migrate, Default::default(), seen.area);
    }

    fn remove_source(&mut self, seen: Seen) {
        if self.unsettled() {
            return;
        }
        let plan = match self.app.removal_now() {
            Ok(plan) => plan,
            Err(why) => return self.app.set_flash(why),
        };
        if plan.requires_sudo() && self.app.privilege_tool().is_none() {
            self.app
                .set_flash("no privilege tool found (sudo/doas/pkexec) — cannot remove");
        } else if !seen.reviewed("R", &plan) {
            self.app.review_key = "R";
            self.app.armed = Some(plan);
        } else {
            // The sudo loop, never the update's ignore list: a failed removal
            // is a failed removal (#23).
            let update = self.app.opts.update.for_removal();
            self.start(plan, app::ExecKind::Removal, update, seen.area);
        }
    }

    /// Close a finished console: every console lands on a refreshing screen —
    /// no result modal (user decision 2026-07-08). Migrations return to the
    /// overlap screen for the verify/remove step.
    fn finish_exec(&mut self) {
        let Some(report) = self.app.take_exec_report() else {
            return;
        };
        self.rescan();
        let app = &mut self.app;
        match app.exec_kind() {
            app::ExecKind::Update => {
                let update = app.opts.update.clone();
                app.finish_update(&report, &update)
            }
            app::ExecKind::Migrate => app.finish_migration(&report),
            app::ExecKind::Removal => app.finish_removal(&report),
            app::ExecKind::Install => {
                app.finish_one(&report);
                let timeout = self.config.scan.provider_timeout_secs;
                if let Some(view) = &mut app.search {
                    view.installed(&report, move || SystemCommandRunner::new(timeout));
                }
            }
            app::ExecKind::Rebuild
            | app::ExecKind::Remove
            | app::ExecKind::Clean
            | app::ExecKind::Restart => app.finish_one(&report),
        }
    }
}
