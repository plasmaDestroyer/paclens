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
mod session;
mod theme;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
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
        // Old numbers first, marked as such, while a scan replaces them. A
        // cold dashboard fills in as each source reports.
        let cached = scanner::load_shown(config, config_path)?;
        let scan_now = refresh || cached.as_ref().is_none_or(|(_, stale)| *stale);
        let mut app = App::new(
            cached.map_or_else(ScanResult::empty, |(scan, _)| scan),
            theme,
            app::AppOptions::from_config(config, executor::sudo::detect(config)),
        );
        app.set_db_lock(scanner::probe_db_lock());
        let mut session = session::Session::new(app, config, config_path, rgb);
        if scan_now {
            session.scan();
        }
        session.run(&mut terminal)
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

fn scroll_why(app: &mut App, area: Rect, delta: i16) {
    let (_, limit) = draw::expanded_why(app, area);
    if let Some(top) = &mut app.why_scroll {
        *top = (*top).min(limit).saturating_add_signed(delta).min(limit);
    }
}

fn scroll_prompt(app: &mut App, area: Rect, delta: i16) {
    if let Some(view) = &mut app.prompt {
        let (_, limit) = draw::prompt_rows(&view.text, draw::page_areas(area, &app.theme).0);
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
