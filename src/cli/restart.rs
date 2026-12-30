//! Restarting services that still run files an upgrade replaced: `paclens
//! restart [UNIT…]`, the question after an update, and the few helpers full
//! auto restarts by itself (design §13, 2026-12-24).
//! Nothing is picked for the user: a stale service can be the app they work in.

use std::io::Write;

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};

use crate::analyzer::services::{
    UnitScope, is_quiet_helper, parse_system_list, system_list_command,
};
use crate::analyzer::{StaleUnit, history::last_transaction_finished};
use crate::cli::output::Kind;
use crate::cli::style::Styles;
use crate::config::{Config, schema::RestartServices};
use crate::executor::{self, StepRunner, UpdateLog, sudo};
use crate::scanner::Before;
use crate::update_view::live::RawGuard;
use crate::{planner, scanner};

/// What can be restarted now, the system's own first.
struct Found {
    units: Vec<StaleUnit>,
    /// Stale but left out, by name.
    kept: Vec<String>,
    /// The system's own could not be listed without a password, but
    /// `checkservices` can be run to ask about them itself.
    unlisted: bool,
    listed: bool,
}

fn find(tool: Option<&str>) -> Found {
    let (yours, mut kept) = scanner::restartable_units();
    let available = tool.is_some() && crate::providers::binary_on_path("checkservices");
    // Only where sudo is unlocked already: a list is no reason to ask.
    let listed = (available && tool == Some("sudo") && sudo::refresh())
        .then(list_system)
        .flatten();
    let (unlisted, was_listed) = (available && listed.is_none(), listed.is_some());
    let own = scanner::own_units();
    let (mut units, left): (Vec<_>, Vec<_>) = listed
        .unwrap_or_default()
        .into_iter()
        .partition(|u| u.restart_command().is_some() && !own.contains(&u.unit));
    kept.extend(left.into_iter().map(|u| u.unit));
    for unit in yours {
        if !units
            .iter()
            .any(|u| u.unit == unit.unit && u.scope == unit.scope)
        {
            units.push(unit);
        }
    }
    system_first(&mut units);
    Found {
        units,
        kept,
        unlisted,
        listed: was_listed,
    }
}

/// The order the list is numbered in, so a number picks the name beside it.
fn system_first(units: &mut [StaleUnit]) {
    units.sort_by_key(|u| u.scope != UnitScope::System);
}

/// `sudo -n checkservices`, told to list and restart nothing.
fn list_system() -> Option<Vec<StaleUnit>> {
    let out = std::process::Command::new("sudo")
        .arg("-n")
        .args(system_list_command())
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    out.status.success().then(|| parse_system_list(&text))
}

pub fn run(
    config: &Config,
    names: &[String],
    stdin_is_tty: bool,
    s: &Styles,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        stdin_is_tty,
        Kind::NeedsPerson.stop("restart needs a terminal to ask on")
    );
    let tool = executor::sudo::detect(config);
    let found = find(tool);
    let (picked, system) = if names.is_empty() {
        ask(&found, s)?
    } else {
        (named(&found.units, names)?, false)
    };
    restart(config, &picked, system, tool)
}

fn restart(
    config: &Config,
    picked: &[StaleUnit],
    system: bool,
    tool: Option<&str>,
) -> anyhow::Result<()> {
    let plan = planner::plan_restart(picked, system);
    if plan.is_empty() {
        println!("nothing restarted");
        return Ok(());
    }
    let mut log = UpdateLog::open_default()?;
    let report = executor::execute(&plan, &executor::InteractiveRunner, &mut log, tool);
    super::update::outcome(&report, &config.update.for_removal())
}

/// The end of `paclens update`, when it changed packages: is a reboot due,
/// and which services should be restarted? `asks` is off when a step of the
/// run already took care of them.
pub fn after_update(
    config: &Config,
    before: &Before,
    asks: bool,
    s: &Styles,
) -> anyhow::Result<()> {
    if !before.packages_changed() {
        return Ok(());
    }
    let kernel = scanner::read_running_kernel();
    let due = kernel.as_ref().and_then(|k| k.due());
    if let Some(note) = &due {
        println!("\n{} {}", s.warn("!"), s.title(note));
    }
    let popup = kernel
        .as_ref()
        .filter(|k| before.reboot_is_new(k))
        .and(due.as_deref())
        .and_then(|note| executor::full_auto::notify_reboot(&config.update, note));
    if asks
        && config.update.restart_services() == RestartServices::Ask
        && last_transaction_finished(&scanner::pacman_log()).unwrap_or(true)
    {
        let gone = kernel.is_some_and(|k| k.modules_gone());
        offer(config, gone, s)?;
    }
    // Leaving now would end the thread before the popup is up.
    if let Some(popup) = popup {
        let _ = popup.join();
    }
    Ok(())
}

fn offer(config: &Config, modules_gone: bool, s: &Styles) -> anyhow::Result<()> {
    let tool = executor::sudo::detect(config);
    let found = find(tool);
    if found.units.is_empty() {
        return Ok(());
    }
    let quiet: Vec<StaleUnit> = found
        .units
        .iter()
        .filter(|u| is_quiet_helper(u))
        .cloned()
        .collect();
    let width = width();
    let text = summary(&found, width, s);
    let menu = menu(&found, &quiet, modules_gone, width, s);
    println!();
    for line in text.iter().chain(&menu) {
        println!("{line}");
    }
    let key = read_key(!quiet.is_empty())?;
    // The choice is made: its result takes the menu's place, and the list
    // that of the names above it too.
    let gone = menu.len() + if key == 'c' { text.len() } else { 0 };
    crossterm::execute!(
        std::io::stdout(),
        crossterm::cursor::MoveUp(gone as u16),
        crossterm::terminal::Clear(crossterm::terminal::ClearType::FromCursorDown)
    )?;
    if key != 'c' {
        println!();
    }
    match key {
        // "All" is the names on screen, never `checkservices`, which finds
        // its own.
        'a' => restart(config, &found.units, false, tool),
        'h' => restart(config, &quiet, false, tool),
        'c' => {
            let (picked, system) = ask(&found, s)?;
            restart(config, &picked, system, tool)
        }
        _ => {
            println!("{}", s.dim("  later: paclens restart"));
            Ok(())
        }
    }
}

fn width() -> usize {
    crossterm::terminal::size().map_or(80, |(w, _)| usize::from(w))
}

/// One key press, no enter: `a`, `h`, `c`, or one that means later. What was
/// typed while the update ran is thrown away, not taken for an answer.
fn read_key(helpers: bool) -> anyhow::Result<char> {
    // SAFETY: tcflush only discards this terminal's unread input.
    unsafe { libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH) };
    let _raw = RawGuard::new()?;
    loop {
        match next_key()? {
            KeyCode::Char('a' | 'A') => return Ok('a'),
            KeyCode::Char('h' | 'H') if helpers => return Ok('h'),
            KeyCode::Char('c' | 'C') => return Ok('c'),
            KeyCode::Char('n' | 'N' | 'q') | KeyCode::Enter | KeyCode::Esc => return Ok('n'),
            _ => {}
        }
    }
}

/// The next key in raw mode. ^C and ^D are esc; a letter held with ctrl or
/// alt is not that letter, so it is skipped.
fn next_key() -> anyhow::Result<KeyCode> {
    loop {
        let Event::Key(key) = read()? else { continue };
        let held = KeyModifiers::CONTROL | KeyModifiers::ALT;
        match key.code {
            _ if key.kind != KeyEventKind::Press => {}
            KeyCode::Char('c' | 'd') if key.modifiers == KeyModifiers::CONTROL => {
                return Ok(KeyCode::Esc);
            }
            KeyCode::Char(_) if key.modifiers.intersects(held) => {}
            code => return Ok(code),
        }
    }
}

/// A unit's name as a person would say it: `app-t3\\x2dtray@autostart.service`
/// is `t3-tray`. For reading only, commands take the real one.
fn short(unit: &StaleUnit) -> String {
    let name = unit.unit.replace("\\x2d", "-");
    let name = name.trim_end_matches(".service");
    let name = name.split_once('@').map_or(name, |(name, _)| name);
    let name = match name.strip_prefix("dbus-:").and_then(|n| n.split_once('-')) {
        Some((_, name)) => name,
        None => name.strip_prefix("app-").unwrap_or(name),
    };
    name.to_string()
}

/// As many names as fit in `room` columns, then how many are left.
fn fit(units: &[&StaleUnit], room: usize) -> String {
    let mut out = String::new();
    for (i, unit) in units.iter().enumerate() {
        let name = short(unit);
        let sep = if i == 0 { "" } else { ", " };
        let left = units.len() - i - 1;
        let tail = if left == 0 {
            0
        } else {
            format!(", +{left}").len()
        };
        if i > 0 && out.chars().count() + sep.len() + name.chars().count() + tail > room {
            return format!("{out}, +{}", units.len() - i);
        }
        out.push_str(sep);
        out.push_str(&name);
    }
    out
}

fn groups(units: &[StaleUnit]) -> [(&'static str, Vec<&StaleUnit>); 2] {
    let (system, yours) = units.iter().partition(|u| u.scope == UnitScope::System);
    [("system", system), ("yours", yours)]
}

fn heading(n: usize, s: &Styles) -> String {
    let n = crate::format::count(n, "stale service");
    format!("{} {}", s.warn("!"), s.title(&n))
}

/// How many still run old files, and whose they are.
fn summary(found: &Found, width: usize, s: &Styles) -> Vec<String> {
    let mut out = vec![heading(found.units.len(), s)];
    for (whose, units) in groups(&found.units) {
        if !units.is_empty() {
            out.push(format!(
                "  {whose:<6}  {}",
                s.dim(&fit(&units, width.saturating_sub(10)))
            ));
        }
    }
    if found.unlisted {
        out.push(format!("  system  {}", s.dim("checkservices lists them")));
    }
    out
}

/// What "all" is called: only what is listed.
fn all(found: &Found) -> &'static str {
    if found.unlisted {
        "all of yours"
    } else {
        "all"
    }
}

/// The keys, one a line, a blank one before them.
fn menu(
    found: &Found,
    quiet: &[StaleUnit],
    modules_gone: bool,
    width: usize,
    s: &Styles,
) -> Vec<String> {
    let mut keys = vec![("a", format!("restart {}", all(found)))];
    // Nothing to tell apart where they are all there is.
    if !quiet.is_empty() && quiet.len() < found.units.len() {
        let names = fit(&quiet.iter().collect::<Vec<_>>(), width.saturating_sub(14));
        keys.push(("h", format!("only {names}")));
    }
    keys.push(("c", "choose".into()));
    let later = if modules_gone {
        "later, the reboot restarts them"
    } else {
        "later"
    };
    keys.push(("enter", later.into()));
    let line = |(key, what): (&str, String)| {
        format!("  {}  {what}", s.summary_updates(&format!("{key:<5}")))
    };
    std::iter::once(String::new())
        .chain(keys.into_iter().map(line))
        .collect()
}

/// Run as the last step of a full auto update (`restart --auto`): the quiet
/// helpers go, the rest is named. A problem here is told, never guessed at.
pub fn auto(config: &Config, s: &Styles) -> anyhow::Result<()> {
    let leave = |why: &str| println!("{}", s.dim(&format!("services skipped: {why}")));
    // Only what the run it belongs to added to the log: an earlier run's
    // packages are no reason to restart anything now.
    let from = std::env::var(executor::LOG_FROM).unwrap_or_default();
    let Some(log) = scanner::pacman_log_after(&from) else {
        leave("cannot tell from pacman's log what this run changed");
        return Ok(());
    };
    if last_transaction_finished(&log) != Some(true) {
        leave("no packages changed, or pacman did not finish");
        return Ok(());
    }
    if scanner::read_running_kernel().is_some_and(|k| k.modules_gone()) {
        leave("reboot due");
        return Ok(());
    }
    let tool = executor::sudo::detect(config);
    let found = find(tool);
    if !found.listed {
        leave("system ones need checkservices and unlocked sudo");
    }
    let (quiet, rest): (Vec<_>, Vec<_>) = found.units.into_iter().partition(is_quiet_helper);
    if !rest.is_empty() {
        let n = rest.len();
        println!("{n} more: paclens restart");
    }
    for step in planner::plan_restart(&quiet, false).steps {
        let argv = executor::effective_command(&step, tool);
        let command = crate::format::display_command(&argv);
        println!(":: {command}");
        // No session of its own: this runs inside the update's.
        UpdateLog::open_default()?.line(&format!("full auto restarts services — {command}"));
        let code = executor::InteractiveRunner.run(&argv)?;
        anyhow::ensure!(code == Some(0), "a service did not restart, see above");
    }
    Ok(())
}

fn named(units: &[StaleUnit], names: &[String]) -> anyhow::Result<Vec<StaleUnit>> {
    names
        .iter()
        .map(|name| {
            let full = format!("{name}.service");
            let mut found = units
                .iter()
                .filter(|u| u.unit == *name || u.unit == full || short(u) == *name);
            let unit = found.next();
            anyhow::ensure!(
                found.next().is_none(),
                Kind::NotFound.stop(format!(
                    "{name:?} is both a system service and one of yours: `paclens restart` lists them, pick one by number"
                ))
            );
            unit.cloned().ok_or_else(|| {
                Kind::NotFound.stop(format!(
                    "{name:?} is not a service paclens can restart here: `paclens restart` lists them"
                ))
            })
        })
        .collect()
}

fn ask(found: &Found, s: &Styles) -> anyhow::Result<(Vec<StaleUnit>, bool)> {
    let units = &found.units;
    let count = units.len() + usize::from(found.unlisted);
    if units.is_empty() {
        println!("no stale services of yours");
    } else {
        println!("{}", heading(units.len(), s));
    }
    for line in numbered(units, width(), s) {
        println!("{line}");
    }
    if found.unlisted {
        println!("\n  {}", s.title("system"));
        println!("  {} checkservices lists them", number(count, s));
    }
    if !found.kept.is_empty() {
        println!("\n  {}", s.dim(&planner::kept_note(&found.kept)));
    }
    if count == 0 {
        return Ok(Default::default());
    }
    // One row that does the looking itself has no "all".
    let hint = match units.is_empty() {
        true => "esc none".to_string(),
        false => format!("1 3-5    0 {}    esc none", all(found)),
    };
    println!("\n  {}", s.dim(&hint));
    loop {
        print!("  {} ", s.summary_updates("restart:"));
        std::io::stdout().flush()?;
        let answer = read_line()?;
        println!();
        match picks(&answer, count, units.len()) {
            Ok(picked) => {
                let chosen = |i: &usize| units.get(*i).cloned();
                return Ok((
                    picked.iter().filter_map(chosen).collect(),
                    picked.contains(&units.len()),
                ));
            }
            Err(why) => println!("  {why}"),
        }
    }
}

/// What is typed until enter; esc at any point is an empty answer.
fn read_line() -> anyhow::Result<String> {
    let mut answer = String::new();
    let mut out = std::io::stdout();
    let _raw = RawGuard::new()?;
    loop {
        match next_key()? {
            KeyCode::Esc => return Ok(String::new()),
            KeyCode::Enter => return Ok(answer),
            KeyCode::Backspace if answer.pop().is_some() => write!(out, "\u{8} \u{8}")?,
            // All of it appears and counts: `x0` is a mistake, not `0`.
            KeyCode::Char(c) if c.is_ascii_graphic() || c == ' ' => {
                answer.push(c);
                write!(out, "{c}")?;
            }
            // One column to erase, whatever was typed.
            KeyCode::Char(_) => {
                answer.push('?');
                write!(out, "?")?;
            }
            _ => {}
        }
        out.flush()?;
    }
}

fn number(n: usize, s: &Styles) -> String {
    s.summary_updates(&format!("{n:>2}"))
}

/// The numbered list, by whose they are, in as many columns as fit.
fn numbered(units: &[StaleUnit], width: usize, s: &Styles) -> Vec<String> {
    let widest = units.iter().map(|u| short(u).chars().count()).max();
    // Two before the number, two digits, one after it.
    let cell = widest.unwrap_or(0) + 5;
    let columns = (width / cell).max(1);
    let mut out = Vec::new();
    let mut first = 1;
    for (whose, group) in groups(units) {
        if group.is_empty() {
            continue;
        }
        out.push(String::new());
        out.push(format!("  {}", s.title(whose)));
        let rows = group.len().div_ceil(columns);
        for row in 0..rows {
            let mut line = String::new();
            for i in (row..group.len()).step_by(rows) {
                let name = short(group[i]);
                line.push_str(&format!(
                    "  {} {name:<w$}",
                    number(first + i, s),
                    w = cell - 5
                ));
            }
            out.push(line.trim_end().to_string());
        }
        first += group.len();
    }
    out
}

/// Zero-based picks from an answer over `count` numbered rows; `0` is the
/// first `all`, and a range ends there too.
fn picks(answer: &str, count: usize, all: usize) -> Result<Vec<usize>, String> {
    let answer = answer.trim();
    if answer == "0" {
        return Ok((0..all).collect());
    }
    let mut out = Vec::new();
    for word in answer.split([' ', ',']).filter(|w| !w.is_empty()) {
        let (from, to) = word.split_once('-').unwrap_or((word, word));
        match (from.parse::<usize>(), to.parse::<usize>()) {
            (Ok(from), Ok(to)) if from < to && all < to && to <= count => {
                return Err(format!("{word}: {to} only goes by its own number"));
            }
            (Ok(from), Ok(to)) if 1 <= from && from <= to && to <= count => {
                out.extend(from - 1..to);
            }
            _ => return Err(format!("{word}: 1 to {count}, or 0 alone")),
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_are_numbers_ranges_all_or_none() {
        assert_eq!(picks("\n", 5, 5), Ok(vec![]));
        assert_eq!(picks("3 1,1\n", 5, 5), Ok(vec![0, 2]));
        assert_eq!(picks("2-4", 5, 5), Ok(vec![1, 2, 3]));
        assert_eq!(picks("0", 2, 2), Ok(vec![0, 1]));
        // The third row is `checkservices`: only its own number takes it.
        assert_eq!(picks("0", 3, 2), Ok(vec![0, 1]));
        assert_eq!(picks("3", 3, 2), Ok(vec![2]));
        assert_eq!(picks("1-2 3", 3, 2), Ok(vec![0, 1, 2]));
        assert!(picks("1-3", 3, 2).is_err());
        for bad in [
            "0 1",
            "0-2",
            "x0",
            "0x",
            "6",
            "4-2",
            "y",
            "1 x",
            "-3",
            "2-9999999999999999999999",
        ] {
            assert!(picks(bad, 5, 5).is_err(), "{bad}");
        }
    }

    fn unit(name: &str, scope: UnitScope) -> StaleUnit {
        StaleUnit {
            unit: name.into(),
            scope,
            processes: Vec::new(),
            files: Vec::new(),
            session_critical: false,
        }
    }

    fn plain() -> Styles {
        Styles::resolve(true, crate::config::ColorTheme::None, false)
    }

    #[test]
    fn the_question_groups_the_services_and_only_offers_what_there_is() {
        let quiet = unit("upower.service", UnitScope::System);
        let mut units = vec![quiet.clone()];
        units.extend((0..9).map(|i| unit(&format!("mine-{i}.service"), UnitScope::User)));
        let found = Found {
            units,
            kept: Vec::new(),
            unlisted: false,
            listed: true,
        };
        assert_eq!(
            summary(&found, 40, &plain()),
            [
                "! 10 stale services",
                "  system  upower",
                "  yours   mine-0, mine-1, mine-2, +6",
            ]
        );
        assert_eq!(
            menu(&found, std::slice::from_ref(&quiet), false, 80, &plain()),
            [
                "",
                "  a      restart all",
                "  h      only upower",
                "  c      choose",
                "  enter  later",
            ]
        );
        let keys = menu(&found, &[], true, 80, &plain());
        assert_eq!(keys.len(), 4, "no helper, no h");
        assert!(keys[3].contains("the reboot restarts them"));
        let one = Found {
            units: vec![quiet.clone()],
            ..found
        };
        assert_eq!(menu(&one, &[quiet], false, 80, &plain()).len(), 4, "a is h");
    }

    #[test]
    fn the_system_s_own_are_named_even_when_they_cannot_be_listed() {
        let found = Found {
            units: vec![unit("mine.service", UnitScope::User)],
            kept: Vec::new(),
            unlisted: true,
            listed: false,
        };
        let text = summary(&found, 80, &plain());
        assert_eq!(text[2], "  system  checkservices lists them");
        let keys = menu(&found, &[], false, 80, &plain());
        assert_eq!(keys[1], "  a      restart all of yours");
    }

    #[test]
    fn names_read_like_names() {
        for (unit_name, said) in [
            ("upower.service", "upower"),
            ("app-t3\\x2dtray@autostart.service", "t3-tray"),
            ("dbus-:1.1-org.kde.kded6@0.service", "org.kde.kded6"),
        ] {
            assert_eq!(short(&unit(unit_name, UnitScope::User)), said);
        }
    }

    #[test]
    fn a_number_picks_the_name_beside_it() {
        let mut units = vec![
            unit("mine.service", UnitScope::User),
            unit("sys.service", UnitScope::System),
        ];
        system_first(&mut units);
        let shown = numbered(&units, 16, &plain());
        assert_eq!(
            shown,
            ["", "  system", "   1 sys", "", "  yours", "   2 mine"]
        );
        let picked = picks("1", 2, 2).unwrap();
        assert_eq!(units[picked[0]].unit, "sys.service");
    }

    #[test]
    fn the_numbers_run_down_the_columns_and_through_both_groups() {
        let units: Vec<StaleUnit> = [
            ("a", UnitScope::System),
            ("b", UnitScope::User),
            ("c", UnitScope::User),
            ("d", UnitScope::User),
        ]
        .map(|(n, scope)| unit(&format!("{n}.service"), scope))
        .into();
        assert_eq!(
            numbered(&units, 12, &plain()),
            [
                "",
                "  system",
                "   1 a",
                "",
                "  yours",
                "   2 b   4 d",
                "   3 c"
            ]
        );
    }

    #[test]
    fn a_name_works_without_its_suffix_and_an_unknown_one_stops_it() {
        let units = [unit("pipewire.service", UnitScope::User)];
        let ask = |names: &[&str]| {
            named(
                &units,
                &names.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(ask(&["pipewire"]).unwrap().len(), 1);
        assert!(ask(&["pipewire.service", "sddm"]).is_err());
    }

    #[test]
    fn a_name_both_you_and_the_system_have_is_not_guessed() {
        let units = [
            unit("worker.service", UnitScope::System),
            unit("worker.service", UnitScope::User),
        ];
        for name in ["worker", "worker.service"] {
            let err = named(&units, &[name.into()]).unwrap_err();
            assert!(err.to_string().contains("by number"), "{err}");
        }
    }
}
