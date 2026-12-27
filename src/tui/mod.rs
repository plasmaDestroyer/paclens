//! TUI shell: open on the cached scan instantly, scan in the background, and
//! run the multi-screen event loop.
//!
//! Scans run on a worker thread and land through an mpsc channel; the loop
//! polls for key events with a short timeout so the spinner animates and the
//! UI never blocks on a scan. Scan failures flash
//! inline — they never take the TUI down.

pub(crate) mod app;
mod dashboard;
mod draw;
mod exec;
pub(crate) mod input;
pub mod live;
mod search;
mod theme;

use std::io::{IsTerminal, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind, MouseEventKind};
use ratatui::layout::{Position, Rect};

use crate::config::{Config, schema::RestartServices};
use crate::executor::{self, UpdateLog};
use crate::model::ScanResult;
use crate::planner;
use crate::providers::SystemCommandRunner;
use crate::scanner;

use app::{App, InputMode};
use dashboard::Focus;
use input::{
    Action, map_cleanup_key, map_dashboard_key, map_exec_key, map_filter_key, map_global_key,
    map_history_key, map_log_key, map_overlaps_key, map_packages_key,
};
use theme::Theme;

/// How long the loop waits for a key before ticking the spinner and checking
/// the scan channel. Also the spinner's frame rate.
const TICK: Duration = Duration::from_millis(120);

/// What a scan reports back as it runs.
enum ScanEvent {
    Progress(scanner::Progress),
    Done(Box<anyhow::Result<ScanResult>>),
}

/// A scan running on a worker thread; results arrive on the channel.
struct ScanJob {
    events: mpsc::Receiver<ScanEvent>,
    /// Something ran since it started: what it finds is old, scan again.
    again: bool,
}

fn spawn_scan(config: Config) -> ScanJob {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
        // Every lane reports as it lands, so the dashboard fills in a row at
        // a time instead of waiting for the slowest network round trip.
        let progress = tx.clone();
        let result = scanner::scan_and_store_with(&runner, &config, &|event| {
            let _ = progress.send(ScanEvent::Progress(event));
        });
        let _ = tx.send(ScanEvent::Done(Box::new(result)));
    });
    ScanJob {
        events: rx,
        again: false,
    }
}

/// Scan what a run left behind: now, or after the scan that is going. Two at
/// once could store the older one last.
fn rescan(app: &mut App, job: &mut Option<ScanJob>, config: &Config) {
    match job {
        Some(job) => job.again = true,
        None => {
            app.set_scanning(true);
            *job = Some(spawn_scan(config.clone()));
        }
    }
}

/// Open the TUI, run the event loop, and restore the terminal on exit.
///
/// `ratatui::init` installs a panic hook that restores the terminal, so a panic
/// inside the loop will not leave the user's terminal in raw mode.
pub fn run(
    config: &Config,
    refresh: bool,
    config_path: Option<&Path>,
    no_color: bool,
) -> anyhow::Result<()> {
    let rgb = theme::truecolor(std::env::var("COLORTERM").ok().as_deref());
    let theme = Theme::for_terminal(config.general.color_theme(), no_color, rgb);

    let mut terminal = ratatui::init();
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        wheel_reports(false);
        hook(info);
    }));
    wheel_reports(true);
    let result = (|| {
        // Warm cache → open on it instantly. Cold or --refresh → open on a
        // splash and let the background scan fill it in.
        let cached = if refresh {
            None
        } else {
            scanner::load_cached(config, config_path)?
        };
        let start_scanning = cached.is_none();
        let mut app = App::new(
            cached.unwrap_or_else(ScanResult::empty),
            theme,
            app::AppOptions::from_config(config, executor::sudo::detect(config)),
        );
        app.set_db_lock(scanner::probe_db_lock());
        let mut job = None;
        if start_scanning {
            app.set_scanning(true);
            job = Some(spawn_scan(config.clone()));
        }
        run_loop(&mut terminal, &mut app, job, config, config_path, rgb)
    })();
    wheel_reports(false);
    ratatui::restore();
    result
}

/// Ask the terminal for the wheel. Buttons only: crossterm's own capture also
/// reports every movement, a redraw each.
fn wheel_reports(on: bool) {
    let mode = if on { 'h' } else { 'l' };
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b[?1000{mode}\x1b[?1006{mode}");
    let _ = out.flush();
}

#[derive(Default)]
pub(crate) struct RunTitle(bool);

impl RunTitle {
    pub(crate) fn set(&mut self, out: &mut impl Write, label: &str) -> std::io::Result<()> {
        if !self.0 {
            self.0 = true;
            write!(out, "\x1b[22;2t")?;
        }
        let safe = crate::format::display_command(&[label.to_owned()]);
        write!(out, "\x1b]2;paclens · {safe}\x07")?;
        out.flush()
    }

    pub(crate) fn restore(&mut self, out: &mut impl Write) {
        if std::mem::take(&mut self.0) {
            let _ = out.write_all(b"\x1b[23;2t");
            let _ = out.flush();
        }
    }
}

impl Drop for RunTitle {
    fn drop(&mut self) {
        self.restore(&mut std::io::stdout());
    }
}

/// Put `text` on the clipboard through the terminal (OSC 52): no clipboard
/// tool needed, and it works over SSH.
fn copy(out: &mut impl Write, text: &str) -> std::io::Result<()> {
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    out.flush()
}

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            let six = (bits >> (18 - 6 * i)) & 63;
            out.push(if i > three.len() {
                '='
            } else {
                char::from(SET[six as usize])
            });
        }
    }
    out
}

#[test]
fn copying_wraps_the_whole_text_in_base64() -> std::io::Result<()> {
    for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v")] {
        assert_eq!(base64(plain.as_bytes()), coded);
    }
    let mut out = Vec::new();
    copy(&mut out, "é — ok\n")?;
    assert_eq!(out, b"\x1b]52;c;w6kg4oCUIG9rCg==\x07");
    Ok(())
}

#[test]
fn title_stack_balances_and_escapes_steps() -> std::io::Result<()> {
    let mut title = RunTitle::default();
    let mut out = Vec::new();
    title.set(&mut out, "first")?;
    title.set(&mut out, "second\x07\x1b")?;
    title.restore(&mut out);
    title.restore(&mut out);
    let text = String::from_utf8_lossy(&out);
    assert_eq!(text.matches("\x1b[22;2t").count(), 1);
    assert_eq!(text.matches("\x1b[23;2t").count(), 1);
    assert_eq!(text.matches('\x07').count(), 2);
    Ok(())
}

/// The last look before an update starts: what the plan was built on still
/// holds. For the dashboard and [`live`] alike.
fn preflight(
    runner: &dyn crate::providers::CommandRunner,
    plan: &crate::model::ActionPlan,
) -> Result<(), String> {
    check_holds(runner, plan)?;
    let prefix = |s: &crate::model::ActionStep| {
        let at = s.command.iter().position(|w| w == "--prefix")?;
        s.command.get(at + 1).cloned()
    };
    let npm = crate::model::SourceId::npm();
    for step in plan.steps.iter().filter(|s| s.source_id == npm) {
        if crate::providers::npm::update_prefix(runner).ok() != prefix(step) {
            return Err("npm prefix changed or unsafe - refresh or deselect npm".into());
        }
    }
    Ok(())
}

fn check_holds(
    runner: &dyn crate::providers::CommandRunner,
    plan: &crate::model::ActionPlan,
) -> Result<(), String> {
    let Some(names) = plan
        .steps
        .iter()
        .find(|s| s.source_id == crate::model::SourceId::aur())
        .and_then(|s| s.command.windows(2).find(|pair| pair[0] == "--ignore"))
        .map(|pair| pair[1].as_str())
    else {
        return Ok(());
    };
    let Ok((offers, true)) = crate::providers::pacman::sync_inventory(runner) else {
        return Err(format!(
            "Incomplete repo list - review hold on {}",
            names.split(',').next().unwrap_or_default()
        ));
    };
    for name in names.split(',') {
        if offers.iter().any(|o| o.name == name) {
            return Err(format!("Now in a repo - review hold on {name}"));
        }
    }
    Ok(())
}

fn run_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    mut job: Option<ScanJob>,
    config: &Config,
    config_path: Option<&Path>,
    rgb: bool,
) -> anyhow::Result<()> {
    let decorate = app.theme.glyphs == crate::glyphs::UNICODE && std::io::stdout().is_terminal();
    let mut title = RunTitle::default();
    let mut exec_session: Option<exec::ExecSession> = None;
    let mut before: Option<scanner::Before> = None;
    // Rebuild the copy plan on confirmation with the timestamp we showed.
    let mut copy_dir = None;
    loop {
        // The scrolloff math needs the package table's viewport; only the
        // loop may mutate, so it feeds the size in before every draw.
        if let Ok(size) = terminal.size() {
            if app.screen() == app::Screen::Packages {
                app.set_pkg_viewport(draw::pkg_body_rows(
                    app,
                    Rect::from((Position::ORIGIN, size)),
                ));
            }
            if app.attention_scroll > 0 {
                let limit = draw::attention_limit(Rect::from((Position::ORIGIN, size)), app);
                app.attention_scroll = app.attention_scroll.min(limit);
            }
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
        let drawn_mode = app.input_mode();
        let mut displayed = None;
        let area = terminal
            .draw(|frame| displayed = draw::draw(frame, app))
            .context("failed to draw the terminal frame")?
            .area;

        // A lock that appeared, went, or whose holder exited: "wait for it"
        // must not outlive the pacman that held it (#5).
        if let Some(lock) = scanner::recheck_db_lock(app.db_lock()) {
            app.set_db_lock(lock);
        }
        // Land what the background scan has sent since the last frame, so
        // the counts on screen never trail the scan.
        while let Some(active) = &job {
            let again = active.again;
            let mut over = true;
            match active.events.try_recv() {
                Ok(ScanEvent::Progress(scanner::Progress::Partial(scan))) => {
                    app.replace_scan_partial(*scan);
                    over = false;
                }
                Ok(ScanEvent::Progress(scanner::Progress::Phase(id, phase))) => {
                    app.set_phase(id, phase);
                    over = false;
                }
                Ok(ScanEvent::Done(result)) => {
                    match *result {
                        Ok(scan) => {
                            app.replace_scan(scan); // clears the scanning flag
                            if !again {
                                app.review_after_scan();
                            }
                            // After a run, too: a cancelled pacman can leave
                            // the lock behind (#5).
                            app.set_db_lock(scanner::probe_db_lock());
                        }
                        Err(err) => {
                            // The lanes that never reported still have not:
                            // their rows keep last scan's numbers and say so,
                            // rather than turning green on a scan that died.
                            app.fail_scan();
                            app.set_flash(format!("scan failed: {err:#}"));
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    app.fail_scan();
                    app.set_flash("scan worker vanished — press r to retry");
                }
            }
            if over {
                job = None;
                if again {
                    rescan(app, &mut job, config);
                }
            }
        }

        // The commands of an install were made: show them, or run them if
        // they are still the ones on screen.
        if let Some((made, run)) = app.search.as_mut().and_then(|v| v.checked()) {
            app.armed = None;
            let tool = app.privilege_tool();
            app.set_db_lock(scanner::probe_db_lock());
            match made {
                // Another screen came over it: ask again there.
                _ if app.input_mode() != InputMode::Search => {}
                Err(why) => app.set_flash(format!("{why:#}")),
                Ok(made) if made.plan.requires_sudo() && tool.is_none() => {
                    app.set_flash("no privilege tool found (sudo/doas/pkexec)")
                }
                Ok(made) if app.db_lock().blocks(&made.plan) => {
                    if let Some(why) = app.db_lock().explain(tool) {
                        app.set_flash(why);
                    }
                }
                Ok(made)
                    if run
                        && displayed.as_ref() == Some(&made.plan)
                        && terminal.size().ok() == Some(area.as_size()) =>
                {
                    let (rows, cols) = draw::exec_pty_size(area.width, area.height);
                    before = made.upgrade.then(scanner::Before::now);
                    app.start_update(rows, cols, &made.plan, app::ExecKind::Install);
                    let update = crate::config::schema::Update {
                        // What needs no sudo gets a session of its own, where
                        // the password is not remembered.
                        parallel: true,
                        ..app.opts.update.for_removal()
                    };
                    exec_session = Some(exec::start(
                        made.plan,
                        tool.map(String::from),
                        (rows, cols),
                        None,
                        update,
                    ));
                }
                Ok(made) => {
                    app.review_key = "i";
                    app.armed = Some(made.plan);
                    if let Some(view) = &mut app.search {
                        view.pending = made.pending;
                    }
                }
            }
            continue;
        }

        // Land streamed execution output, if a session is running.
        if let Some(session) = &exec_session {
            loop {
                match session.events.try_recv() {
                    Ok(exec::ExecEvent::Prime(ready)) => {
                        if let Some(d) = app.dashboard_mut() {
                            d.prime = ready;
                            if !ready && d.asking == Some(Focus::Password) {
                                d.answered();
                            }
                        }
                    }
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
                    Ok(exec::ExecEvent::Step(label)) => {
                        if decorate {
                            let _ = title.set(&mut std::io::stdout(), &label);
                        }
                    }
                    Ok(exec::ExecEvent::Progress { exited, total }) => {
                        app.exec_progress(exited, total)
                    }
                    Ok(exec::ExecEvent::Unanswered) => app.leave_prompt(),
                    Ok(exec::ExecEvent::Bytes(bytes)) => app.exec_feed(&bytes),
                    Ok(exec::ExecEvent::Done(report)) => {
                        if app.exec().is_some_and(|v| v.dashboard.is_none()) {
                            app.exec_feed(b"\r\n\x1b[2mdone\x1b[0m\r\n");
                        }
                        // Capture the tool's error before appending our own notices.
                        app.exec_finish(report);
                        if let Some(before) = before.take()
                            && before.packages_changed()
                        {
                            let update = app.opts.update.clone();
                            after_update(app, &before, &update);
                        }
                        exec_session = None;
                        // Hidden: nobody is looking at the console to
                        // dismiss it, so the run lands on its own.
                        // Keep sudo rejection and lockout visible on the dashboard.
                        let nothing_ran = app
                            .exec()
                            .and_then(|v| v.done.as_ref())
                            .is_some_and(|r| r.executed() == 0);
                        if app.exec_hidden()
                            || (nothing_ran && app.exec().is_some_and(|v| v.dashboard.is_none()))
                        {
                            finish_exec(app, &mut job, config);
                        }
                        break;
                    }
                    Ok(exec::ExecEvent::Failed(err)) => {
                        app.take_exec_report();
                        app.set_flash(format!("update failed: {err}"));
                        exec_session = None;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        exec_session = None;
                        break;
                    }
                }
            }
        }

        if exec_session.is_none() {
            title.restore(&mut std::io::stdout());
        }

        let now = std::time::Instant::now();
        if let Some(asker) = app.check_prompt(now)
            && let Some(session) = &exec_session
        {
            session.say_yes(asker);
        }
        if app.should_notify(now) {
            crate::executor::full_auto::notify_waiting();
        }

        // A mode switch (especially passthrough) must be visible before
        // reading keys under its new rules.
        if app.input_mode() != drawn_mode {
            continue;
        }
        // Wait for a key with a timeout so the spinner keeps animating.
        let tick = TICK;
        if !event::poll(tick).context("failed to poll for terminal events")? {
            app.tick();
            continue;
        }
        // Resized since the last draw: show it before a key counts.
        if terminal.size().is_ok_and(|now| now != area.as_size()) {
            continue;
        }
        let mode = app.input_mode();
        let action = read_action(mode, app.exec_is_done(), app.hold_console())?;
        let on_screen =
            !draw::too_small(area) && terminal.size().is_ok_and(|now| now == area.as_size());
        let action = match action {
            None => continue,
            // Not on screen as drawn: no scrolling, and only ^C goes to the tool.
            Some(action)
                if !on_screen
                    && (matches!(action, Action::Wheel(..)) || input::answers(&action)) =>
            {
                continue;
            }
            // Scrolling is not a key press: what a key showed stays.
            Some(Action::Wheel(delta, x, y)) => {
                match mode {
                    InputMode::Live(Focus::Watch | Focus::Password | Focus::Proceed) => {
                        let rows = draw::plan_rows(area, app);
                        if let Some(d) = app.dashboard_mut() {
                            d.scroll(delta * 3, rows);
                        }
                    }
                    InputMode::Live(_) | InputMode::Exec => {
                        if let (Some(keys), Some(session)) =
                            (app.scroll_exec(delta * 3), &exec_session)
                        {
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
                continue;
            }
            Some(action) => action,
        };
        // A key press dismisses any flash; handlers set fresh ones below.
        app.clear_flash();
        let armed = app.armed.take();
        let checking = app.search.as_mut().and_then(|v| v.check.take());
        let backup = copy_dir.take();
        let key_shown = std::mem::replace(&mut app.review_key, "u");
        let reviewed = |key: &str, plan: &crate::model::ActionPlan| {
            key_shown == key
                && displayed.as_ref() == Some(plan)
                && terminal.size().ok() == Some(area.as_size())
        };
        if !matches!(
            action,
            Action::Ignore | Action::ExecKey(_) | Action::ExecDismiss | Action::HideExec
        ) {
            app.note_activity();
        }

        match action {
            // Quitting would kill a run going on in the background.
            Action::Quit if app.exec_hidden() => {
                app.set_flash("an update is running — u to show it");
            }
            Action::Quit => return Ok(()),
            Action::Next | Action::Prev
                if mode == InputMode::Packages && app.preview_scroll.is_some() =>
            {
                app.preview_scroll = app.preview_scroll.map(|top| {
                    top.saturating_add_signed(if action == Action::Next { 1 } else { -1 })
                });
            }
            Action::Next | Action::Prev
                if mode == InputMode::Overlaps
                    && app.is_migrate_open()
                    && !app.is_removal_armed() =>
            {
                app.migration_scroll = app
                    .migration_scroll
                    .saturating_add_signed(if action == Action::Next { 1 } else { -1 });
            }
            Action::Next => {
                if app.log_view().is_some() {
                    app.log_scroll(1);
                } else {
                    app.on_next();
                }
            }
            Action::Prev => {
                if app.log_view().is_some() {
                    app.log_scroll(-1);
                } else {
                    app.on_prev();
                }
            }
            Action::Refresh => {
                // Background re-scan; the dashboard shows the spinner while
                // the current data stays interactive.
                if job.is_none() && !app.exec_hidden() {
                    app.set_scanning(true);
                    job = Some(spawn_scan(config.clone()));
                }
            }
            // The package list needs only what is installed, which lands
            // long before any update check comes back.
            Action::OpenPackages => match app.dash_source().map(|s| s.id.clone()) {
                // A source that has reported can be opened while the others
                // are still out — its own list is complete.
                Some(id) if app.source_counted(&id) => app.open_packages(),
                Some(id) => app.set_flash(format!("still counting {id}…")),
                None => {}
            },
            // Both read analyzer output over the full package set; opening
            // them mid-scan would show an answer derived from half a machine.
            Action::OpenOverlaps => {
                if app.scan_settled() {
                    app.open_overlaps()
                } else {
                    app.set_flash("still scanning — overlaps need the whole package list");
                }
            }
            Action::OpenStorage => {
                if app.scan_settled() {
                    app.open_storage()
                } else {
                    app.set_flash("still scanning - storage needs the full inventory");
                }
            }
            Action::NextFinding => app.next_finding(),
            Action::OpenCleanup => {
                if app.scan_settled() {
                    app.open_cleanup()
                } else {
                    app.set_flash("still scanning — cleanup needs the whole package list");
                }
            }
            Action::OpenHistory => app.open_history(),
            Action::OpenRestart if app.exec_hidden() => {
                app.set_flash("an update is running - restart services after it");
            }
            Action::OpenRestart if app.exec_is_done() && !app.restart_ready => {
                finish_exec(app, &mut job, config)
            }
            Action::OpenRestart => {
                finish_exec(app, &mut job, config);
                let (units, kept) = scanner::restartable_units();
                let system = app.privilege_tool().is_some()
                    && crate::providers::binary_on_path("checkservices");
                if units.is_empty() && !system {
                    app.set_flash("no stale services of yours");
                } else {
                    app.restart = Some(app::RestartView::new(units, kept, system));
                }
            }
            Action::Pick(input::Pick::Close) => app.restart = None,
            Action::Pick(input::Pick::Run) => {
                // Only the commands on screen, and only when all of them are.
                let plan = app.restart.as_ref().map(app::RestartView::plan);
                if let Some(plan) = plan
                    && !plan.is_empty()
                    && draw::restart_fits(area, app)
                    && terminal.size().ok() == Some(area.as_size())
                {
                    app.restart = None;
                    let (rows, cols) = draw::exec_pty_size(area.width, area.height);
                    app.start_exec(rows, cols, app::ExecKind::Restart);
                    exec_session = Some(exec::start(
                        plan,
                        app.privilege_tool().map(String::from),
                        (rows, cols),
                        None,
                        app.opts.update.for_removal(),
                    ));
                }
            }
            Action::Pick(pick) => {
                if let Some(view) = &mut app.restart {
                    match pick {
                        input::Pick::Move(delta) => view.move_by(delta),
                        input::Pick::Toggle => view.toggle(),
                        _ => view.toggle_all(),
                    }
                }
            }
            // The commands were on screen: back to the results.
            Action::Back
                if app.screen() == app::Screen::Search
                    && (armed.is_some() || checking.is_some()) => {}
            Action::Back => match app.screen() {
                app::Screen::Search => app.close_search(),
                app::Screen::Dashboard => app.focus_sources(),
                app::Screen::Overlaps => app.close_overlaps(),
                app::Screen::Storage => app.back_storage(),
                app::Screen::Cleanup => app.back_cleanup(),
                app::Screen::History => app.back_history(),
                _ => app.back_packages(),
            },
            Action::NextPage => {
                if app.log_view().is_some() {
                    app.log_scroll(20);
                } else {
                    match app.screen() {
                        app::Screen::Search => app.search_move(20),
                        _ => app.pkg_move(20),
                    }
                }
            }
            Action::PrevPage => {
                if app.log_view().is_some() {
                    app.log_scroll(-20);
                } else {
                    match app.screen() {
                        app::Screen::Search => app.search_move(-20),
                        _ => app.pkg_move(-20),
                    }
                }
            }
            Action::OpenSearch => {
                app.open_search(|| {
                    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
                    crate::cli::install::sources(&runner, config)
                });
            }
            Action::FilterChar(_)
            | Action::FilterBackspace
            | Action::FilterAccept
            | Action::FilterCancel
                if mode == InputMode::SearchField =>
            {
                let timeout = config.scan.provider_timeout_secs;
                if let Some(view) = &mut app.search
                    && view.edit(action, move || SystemCommandRunner::new(timeout))
                {
                    app.close_search();
                }
            }
            Action::Mark => {
                if let Some(why) = app.search.as_mut().and_then(|v| v.mark()) {
                    app.set_flash(why);
                }
            }
            Action::Install if app.exec_hidden() => {
                app.set_flash("an update is running — u on the dashboard to show it");
            }
            // The first press shows the commands, the second runs them. They
            // are made anew each time: only what was shown whole runs.
            Action::Install => {
                let run = armed.as_ref().is_some_and(|plan| reviewed("i", plan));
                let update = app.opts.update.clone();
                let tool = app.privilege_tool().map(String::from);
                let timeout = config.scan.provider_timeout_secs;
                let Some(view) = &mut app.search else {
                    continue;
                };
                let started = match checking {
                    // Pressed again while it looks: once is enough.
                    Some(check) => {
                        view.check = Some(check);
                        true
                    }
                    None => {
                        let runner = move || SystemCommandRunner::new(timeout);
                        view.prepare(runner, update, tool, run)
                    }
                };
                if started {
                    app.armed = armed;
                    app.review_key = key_shown;
                } else {
                    app.set_flash("nothing here to install");
                }
            }
            Action::StartFilter => app.start_filter(),
            Action::CycleSort => app.cycle_sort(),
            Action::ToggleHold => app.toggle_hold(),
            // The first press shows the command, the second runs it. Any
            // other key in between forgets it.
            Action::Rebuild | Action::Remove | Action::CleanPacman | Action::CleanAur
                if app.exec_hidden() =>
            {
                app.set_flash("an update is running — u on the dashboard to show it");
            }
            Action::Rebuild | Action::Remove | Action::CleanPacman | Action::CleanAur => {
                let (key, kind, plan) = match action {
                    Action::Remove => ("R", app::ExecKind::Remove, app.remove_plan()),
                    Action::CleanPacman => ("p", app::ExecKind::Clean, app.clean_pacman_plan()),
                    Action::CleanAur => ("a", app::ExecKind::Clean, app.clean_aur_plan()),
                    _ => (
                        "b",
                        app::ExecKind::Rebuild,
                        app.rebuild_plan().ok_or_else(|| {
                            "only an AUR package can be rebuilt, with a helper".into()
                        }),
                    ),
                };
                let tool = app.privilege_tool();
                let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
                let running = plan.as_ref().ok().and_then(|p| {
                    let step = p.steps.first().filter(|_| kind == app::ExecKind::Remove)?;
                    // Flatpak apps are not in pacman's file lists.
                    let name = step.targets.first().filter(|_| step.pacman_db)?;
                    scanner::in_use(&runner, name)
                });
                let plan = match running.map_or(plan, Err) {
                    Ok(plan) => plan,
                    Err(why) => {
                        app.set_flash(why);
                        continue;
                    }
                };
                if plan.requires_sudo() && tool.is_none() {
                    app.set_flash("no privilege tool found (sudo/doas/pkexec)");
                } else if !reviewed(key, &plan) {
                    app.review_key = key;
                    app.armed = Some(plan);
                } else {
                    app.set_db_lock(scanner::probe_db_lock());
                    if let Some(why) = app
                        .db_lock()
                        .blocks(&plan)
                        .then(|| app.db_lock().explain(tool))
                        .flatten()
                    {
                        app.set_flash(why);
                        continue;
                    }
                    let (rows, cols) = draw::exec_pty_size(area.width, area.height);
                    app.start_exec(rows, cols, kind);
                    exec_session = Some(exec::start(
                        plan,
                        tool.map(String::from),
                        (rows, cols),
                        None,
                        app.opts.update.for_removal(),
                    ));
                }
            }
            Action::ToggleWhy => app.toggle_why(),
            Action::ScrollWhy(delta) => scroll_why(app, area, delta),
            Action::ScrollExec(delta) => {
                if let (Some(keys), Some(session)) = (app.scroll_exec(delta), &exec_session) {
                    session.forward(keys);
                }
            }
            Action::FlipDirection => app.flip_migrate_direction(),
            Action::FilterChar(c) => app.filter_push(c),
            Action::FilterBackspace => app.filter_pop(),
            Action::FilterAccept => app.filter_accept(),
            Action::FilterCancel => app.filter_cancel(),
            // A source that has reported can be toggled: its own count is
            // final, whatever the other lanes are still doing.
            Action::Toggle => match app.dash_source().map(|s| s.id.clone()) {
                Some(id) if app.source_counted(&id) => app.toggle_selected(),
                Some(id) => app.set_flash(format!("still counting {id}…")),
                None => {}
            },
            Action::Execute if app.exec_hidden() => app.show_exec(),
            Action::Execute => {
                // The first u shows the commands, the second runs them
                // (2026-12-24); pacman/sudo prompt for themselves inside the
                // pty console. Only the exact plan drawn whole on this frame
                // runs: a changed one is shown again.
                let plan = app.update_plan();
                let shown = reviewed("u", &plan);
                if app.scan_settled() && !shown && armed.as_ref() == Some(&plan) {
                    app.set_flash("the commands do not fit - enlarge or deselect sources");
                    continue;
                }
                let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
                if let Err(reason) = preflight(&runner, &plan) {
                    app.set_flash(reason);
                    continue;
                }
                let tool = app.privilege_tool();
                app.set_db_lock(scanner::probe_db_lock());
                if !app.scan_settled() {
                    // A plan built from half a scan is a plan for a machine
                    // that does not exist. "You're up to date" here would be
                    // a confident wrong answer (design §3).
                    app.set_flash("still checking for updates — the plan is not complete yet");
                } else if plan.is_empty() {
                    app.set_flash("nothing selected to update");
                } else if executor::executable_steps(&plan, tool) == 0 {
                    app.set_flash("no privilege tool found (sudo/doas/pkexec) — cannot update");
                } else if let Some(why) = app
                    .db_lock()
                    .blocks(&plan)
                    .then(|| app.db_lock().explain(tool))
                    .flatten()
                {
                    // Before pacman fails on it with a terse error (#5).
                    app.set_flash(why);
                } else if !shown {
                    app.armed = Some(plan);
                } else {
                    let (rows, cols) = draw::exec_pty_size(area.width, area.height);
                    let mut update = app.opts.update.clone();
                    // A second password prompt would strand a hands-free run.
                    update.sudo_loop |= app.auto();
                    before = Some(scanner::Before::now());
                    app.start_update(rows, cols, &plan, app::ExecKind::Update);
                    exec_session = Some(exec::start(
                        plan,
                        tool.map(String::from),
                        (rows, cols),
                        None,
                        update,
                    ));
                }
            }
            Action::RunMigration | Action::RemoveSource if app.exec_hidden() => {
                app.set_flash("an update is running - u to show it")
            }
            Action::RunMigration => {
                if !app.is_migrate_open() {
                    app.set_flash("open the migration report first (enter)");
                } else if let (Some(report), Some(home)) = (
                    app.migration_report(),
                    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()),
                ) {
                    // The candidate exists whenever the report does.
                    let plan = app
                        .selected_overlap()
                        .map(|c| {
                            let backup =
                                backup.unwrap_or_else(|| planner::migration_backup_dir(&home, c));
                            let plan = planner::plan_migration(&report, c, &home, &backup);
                            let removal = planner::plan_removal(&report, c);
                            (plan, removal, backup)
                        })
                        .filter(|(plan, _, _)| !plan.is_empty());
                    match plan {
                        None => app.set_flash("nothing to copy — the source side has no data"),
                        Some((plan, removal, backup)) => {
                            if !reviewed("x", &plan) {
                                copy_dir = Some(backup);
                                app.review_key = "x";
                                app.armed = Some(plan);
                                continue;
                            }
                            app.stage_removal(removal.map(|plan| app::StagedRemoval {
                                plan,
                                backup: backup.display().to_string(),
                            }));
                            let (rows, cols) = terminal
                                .size()
                                .map(|s| draw::exec_pty_size(s.width, s.height))
                                .unwrap_or((24, 80));
                            app.start_exec(rows, cols, app::ExecKind::Migrate);
                            // Copy steps never escalate — no tool.
                            exec_session = Some(exec::start(
                                plan,
                                None,
                                (rows, cols),
                                None,
                                Default::default(),
                            ));
                        }
                    }
                }
            }
            Action::RemoveSource => match app.armed_removal() {
                None => app.set_flash("nothing to remove — run a migration first (x)"),
                Some(staged) => {
                    let tool = app.privilege_tool();
                    if staged.plan.requires_sudo() && tool.is_none() {
                        app.set_flash("no privilege tool found (sudo/doas/pkexec) — cannot remove");
                    } else {
                        let plan = staged.plan.clone();
                        if !reviewed("R", &plan) {
                            app.review_key = "R";
                            app.armed = Some(plan);
                            continue;
                        }
                        let (rows, cols) = terminal
                            .size()
                            .map(|s| draw::exec_pty_size(s.width, s.height))
                            .unwrap_or((24, 80));
                        app.start_exec(rows, cols, app::ExecKind::Removal);
                        exec_session = Some(exec::start(
                            plan,
                            tool.map(String::from),
                            (rows, cols),
                            None,
                            // The sudo loop, never the update's ignore list:
                            // a failed removal is a failed removal (#23).
                            app.opts.update.for_removal(),
                        ));
                    }
                }
            },
            Action::FocusLeft => app.focus_left(),
            Action::FocusRight => app.focus_right(),
            Action::ToggleTerminal => app.toggle_terminal(),
            Action::ScrollPlan(n) => {
                let rows = draw::plan_rows(area, app);
                if let Some(d) = app.dashboard_mut() {
                    d.scroll(n, rows)
                }
            }
            Action::PasswordKey(key) => {
                if let (Some(session), Some(bytes)) = (&exec_session, input::encode_key(key)) {
                    if let Some(d) = app.dashboard_mut() {
                        d.count_hidden(key);
                    }
                    if key.code == event::KeyCode::Enter {
                        app.manual_input();
                        if let Some(d) = app.dashboard_mut() {
                            d.answered();
                        }
                    }
                    session.secret(bytes);
                }
            }
            Action::AnswerKey(key) => {
                if let (Some(session), Some(bytes)) = (&exec_session, input::encode_key(key)) {
                    app.manual_input();
                    session.proceed(bytes);
                }
            }
            Action::ExecKey(key) => {
                if let (Some(session), Some(bytes)) = (&exec_session, input::encode_key(key)) {
                    if let Some(d) = app.dashboard_mut() {
                        d.count_hidden(key);
                    }
                    app.manual_input();
                    session.forward(bytes);
                }
            }
            Action::ExecDismiss => finish_exec(app, &mut job, config),
            Action::HideExec => app.hide_exec(),
            Action::CloseLog => app.close_log(),
            Action::ToggleHelp => app.toggle_help(),
            Action::OpenThemes => {
                app.picker = Some(theme::Picker::open(
                    &app.theme,
                    rgb,
                    config.general.color_theme(),
                ))
            }
            Action::Theme(key) => {
                if let Some(picker) = app.picker.as_mut()
                    && picker.handle(key, &mut app.theme, config_path)
                {
                    app.picker = None;
                }
            }
            Action::OpenAuto => app.open_auto(),
            Action::Auto(input::AutoKey::Save) => {
                let saved = config_path
                    .context("no config path")
                    .and_then(|path| crate::config::save(path, &app.auto_settings()));
                app.set_flash(match saved {
                    Ok(0) => "nothing to save".into(),
                    Ok(_) => "saved, also for paclens update".to_string(),
                    Err(err) => format!("not saved: {err:#}"),
                });
            }
            Action::Auto(key) => app.auto_key(key),
            Action::AutoWarning(yes) => {
                app.answer_auto_warning(yes && draw::auto_warning_fits(area))
            }
            Action::OpenLog => match UpdateLog::latest_path() {
                Some(path) => match std::fs::read_to_string(&path) {
                    Ok(text) => app.open_log(text),
                    Err(err) => app.set_flash(format!("could not read the log: {err}")),
                },
                None => app.set_flash("no update log yet — nothing has been executed"),
            },
            Action::OpenPrompt => match crate::cli::transcript::prompt(Some(app.scan())) {
                Ok(Some(text)) => {
                    app.prompt = Some(app::PromptView {
                        text,
                        top: 0,
                        copied: false,
                    })
                }
                Ok(None) => app.set_flash("the last run did not fail — nothing to ask about"),
                Err(err) => app.set_flash(format!("no prompt: {err:#}")),
            },
            Action::ScrollPrompt(delta) => scroll_prompt(app, area, delta),
            Action::CopyPrompt => {
                if let Some(view) = &mut app.prompt {
                    copy(&mut std::io::stdout(), &view.text)?;
                    view.copied = true;
                }
            }
            Action::ClosePrompt => app.prompt = None,
            Action::ResizePane(delta) => app.resize_pane(delta),
            Action::Ignore | Action::Wheel(..) => {}
        }
    }
}

/// The end of an update that changed packages, in its console: a reboot that
/// is due now, and the services `S` can restart.
fn after_update(app: &mut App, before: &scanner::Before, update: &crate::config::schema::Update) {
    let mut say = |color: u8, line: String| {
        if let Some(d) = app.dashboard_mut() {
            d.notices.push(line.clone());
        }
        app.exec_feed(format!("\r\n\x1b[{color}m{line}\x1b[0m\r\n").as_bytes())
    };
    if let Some(kernel) = scanner::read_running_kernel()
        && let Some(note) = kernel.due()
    {
        say(33, note.clone());
        if before.reboot_is_new(&kernel) {
            executor::full_auto::notify_reboot(update, &note);
        }
    }
    let services = scanner::restartable_units().0.len();
    if services > 0 && update.restart_services() != RestartServices::Never {
        say(
            33,
            format!(
                "{services} stale service{}: S to restart",
                if services == 1 { "" } else { "s" }
            ),
        );
        app.restart_ready = true;
    }
}

/// Close a finished console: every console lands on a refreshing screen — no
/// result modal (user decision 2026-07-08). Migrations return to the overlap
/// screen for the verify/remove step.
fn finish_exec(app: &mut App, job: &mut Option<ScanJob>, config: &Config) {
    let Some(report) = app.take_exec_report() else {
        return;
    };
    rescan(app, job, config);
    match app.exec_kind() {
        app::ExecKind::Update => {
            let update = app.opts.update.clone();
            app.finish_update(&report, &update)
        }
        app::ExecKind::Migrate => app.finish_migration(&report),
        app::ExecKind::Removal => app.finish_removal(&report),
        app::ExecKind::Install => {
            app.finish_one(&report);
            let timeout = config.scan.provider_timeout_secs;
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

fn scroll_why(app: &mut App, area: Rect, delta: i16) {
    let (_, limit) = draw::expanded_why(app, area);
    if let Some(top) = &mut app.why_scroll {
        *top = (*top).min(limit).saturating_add_signed(delta).min(limit);
    }
}

fn scroll_prompt(app: &mut App, area: Rect, delta: i16) {
    if let Some(view) = &mut app.prompt {
        let (_, limit) = draw::prompt_rows(&view.text, area);
        view.top = view.top.min(limit).saturating_add_signed(delta).min(limit);
        view.copied = false;
    }
}

fn opens_themes(mode: InputMode, code: event::KeyCode) -> bool {
    code == event::KeyCode::Char('T')
        && !matches!(
            mode,
            InputMode::PackageFilter
                | InputMode::SearchField
                | InputMode::Exec
                | InputMode::Live(Focus::Password | Focus::Proceed | Focus::Ask | Focus::Terminal)
        )
}

/// Read the pending event: a key press mapped with the active mode's key map,
/// or the wheel. `None` for the rest, a resize or a click, which dismisses
/// nothing.
fn read_action(mode: InputMode, exec_done: bool, hold: bool) -> anyhow::Result<Option<Action>> {
    Ok(
        match event::read().context("failed to read a terminal event")? {
            Event::Mouse(m) => match m.kind {
                MouseEventKind::ScrollUp => Some(Action::Wheel(-1, m.column, m.row)),
                MouseEventKind::ScrollDown => Some(Action::Wheel(1, m.column, m.row)),
                _ => None,
            },
            Event::Key(key) if key.kind == KeyEventKind::Press => Some(match mode {
                InputMode::Themes => input::map_theme_key(key),
                _ if opens_themes(mode, key.code) => Action::OpenThemes,
                InputMode::Help => Action::ToggleHelp,
                InputMode::AutoWarning => input::map_auto_key(key),
                InputMode::AutoSettings => input::map_auto_settings_key(key),
                InputMode::Dashboard
                | InputMode::Packages
                | InputMode::Overlaps
                | InputMode::Cleanup
                | InputMode::History
                | InputMode::Search
                    if map_global_key(key).is_some() =>
                {
                    map_global_key(key).unwrap_or(Action::Ignore)
                }
                InputMode::Dashboard => map_dashboard_key(key),
                InputMode::Packages => map_packages_key(key),
                InputMode::Why => input::map_why_key(key),
                InputMode::Overlaps => map_overlaps_key(key),
                InputMode::Cleanup => map_cleanup_key(key),
                InputMode::History => map_history_key(key),
                InputMode::PackageFilter | InputMode::SearchField => map_filter_key(key),
                InputMode::Search => input::map_search_key(key),
                InputMode::LogView => map_log_key(key),
                InputMode::Prompt => input::map_prompt_key(key),
                InputMode::Restart => input::map_restart_key(key),
                InputMode::Live(focus) => input::map_live(key, focus, exec_done, hold),
                InputMode::Exec => map_exec_key(key, exec_done, hold),
            }),
            _ => None,
        },
    )
}

#[test]
fn theme_shortcut_respects_text_and_terminal_ownership() {
    let key = event::KeyCode::Char('T');
    for mode in [
        InputMode::Dashboard,
        InputMode::Packages,
        InputMode::Help,
        InputMode::AutoSettings,
        InputMode::Live(Focus::Watch),
    ] {
        assert!(opens_themes(mode, key));
    }
    for mode in [
        InputMode::Exec,
        InputMode::PackageFilter,
        InputMode::Live(Focus::Terminal),
        InputMode::Live(Focus::Password),
        InputMode::Live(Focus::Proceed),
        InputMode::Live(Focus::Ask),
    ] {
        assert!(!opens_themes(mode, key));
    }
}
