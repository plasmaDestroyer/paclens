//! Restarting services that still run files an upgrade replaced: `paclens
//! restart [UNIT…]`, the question after an update, and the few helpers full
//! auto restarts by itself (design §13, 2026-12-24).
//! Nothing is picked for the user: a stale service can be the app they work in.

use std::io::Write;

use crate::analyzer::services::{is_quiet_helper, parse_system_list, system_list_command};
use crate::analyzer::{StaleUnit, history::last_transaction_finished};
use crate::cli::style::Styles;
use crate::config::{Config, schema::RestartServices};
use crate::executor::{self, StepRunner, UpdateLog, sudo};
use crate::scanner::Before;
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
    Found {
        units,
        kept,
        unlisted,
        listed: was_listed,
    }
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
    anyhow::ensure!(stdin_is_tty, "restart needs a terminal to ask on");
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
        println!("\n{}", s.summary_updates(note));
    }
    let popup = kernel
        .as_ref()
        .filter(|k| before.reboot_is_new(k))
        .and(due.as_deref())
        .and_then(|note| executor::full_auto::notify_reboot(&config.update, note));
    if asks
        && config.update.restart_services() == RestartServices::Ask
        && last_transaction_finished(&scanner::pacman_log())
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
    println!("\n{}", s.title(&headline(&found.units)));
    if modules_gone {
        println!(
            "{}",
            s.dim("The reboot restarts them all; before it, some may not start again.")
        );
    }
    let names: Vec<&str> = quiet.iter().map(short).collect();
    if !names.is_empty() {
        println!(
            "{}",
            s.dim(&format!("system helpers: {}", names.join(", ")))
        );
    }
    loop {
        print!("{}", question(quiet.len(), found.units.len()));
        std::io::stdout().flush()?;
        match super::migrate::read_answer()?.trim() {
            "" | "n" | "N" => return Ok(()),
            "y" | "Y" if !quiet.is_empty() => return restart(config, &quiet, false, tool),
            "p" | "P" => {
                let (picked, system) = ask(&found, s)?;
                return restart(config, &picked, system, tool);
            }
            _ => {}
        }
    }
}

/// `upower.service` → `upower`.
fn short(unit: &StaleUnit) -> &str {
    unit.unit.trim_end_matches(".service")
}

fn headline(units: &[StaleUnit]) -> String {
    let n = units.len();
    let (noun, verb) = if n == 1 {
        ("service", "runs")
    } else {
        ("services", "run")
    };
    format!("{n} {noun} still {verb} the old files.")
}

fn question(quiet: usize, all: usize) -> String {
    let helpers = match quiet {
        0 => String::new(),
        1 => "y = the helper, ".into(),
        n => format!("y = the {n} helpers, "),
    };
    format!("Restart now? {helpers}p = pick from {all}, enter = later: ")
}

/// Run as the last step of a full auto update (`restart --auto`): the quiet
/// helpers go, the rest is named. A problem here is told, never guessed at.
pub fn auto(config: &Config, s: &Styles) -> anyhow::Result<()> {
    let leave = |why: &str| println!("{}", s.dim(&format!("services left as they are: {why}")));
    if !last_transaction_finished(&scanner::pacman_log()) {
        leave("pacman did not finish");
        return Ok(());
    }
    if scanner::read_running_kernel().is_some_and(|k| k.modules_gone()) {
        leave("the reboot restarts them, and before it some may not start again");
        return Ok(());
    }
    let tool = executor::sudo::detect(config);
    let found = find(tool);
    if !found.listed {
        leave("listing the system's needs checkservices and an unlocked sudo");
    }
    let (quiet, rest): (Vec<_>, Vec<_>) = found.units.into_iter().partition(is_quiet_helper);
    if !rest.is_empty() {
        let n = rest.len();
        println!("{n} more for you to decide: paclens restart");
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
            let found = units.iter().find(|u| u.unit == *name || u.unit == full);
            found.cloned().ok_or_else(|| {
                anyhow::anyhow!(
                    "{name:?} is not a service paclens can restart here: `paclens restart` lists them"
                )
            })
        })
        .collect()
}

fn ask(found: &Found, s: &Styles) -> anyhow::Result<(Vec<StaleUnit>, bool)> {
    let units = &found.units;
    let count = units.len() + usize::from(found.unlisted);
    if units.is_empty() {
        println!("no service of yours that can be restarted runs replaced files");
    } else {
        println!("{}", s.title("these still run files an upgrade replaced"));
    }
    for (i, u) in units.iter().enumerate() {
        let what = match u.processes.join(", ") {
            none if none.is_empty() => "system".to_string(),
            running => running,
        };
        println!("  {:>2}  {} {}", i + 1, u.unit, s.dim(&format!("({what})")));
    }
    if found.unlisted {
        let what = s.dim("(sudo checkservices: lists them, then asks)");
        println!("  {count:>2}  system services {what}");
    }
    if !found.kept.is_empty() {
        println!("{}", s.dim(&planner::kept_note(&found.kept)));
    }
    if count == 0 {
        return Ok(Default::default());
    }
    println!("{}", s.dim("A restart stops what the service is doing."));
    loop {
        print!("Restart which? (1 3-5, all, enter for none) ");
        std::io::stdout().flush()?;
        match picks(&super::migrate::read_answer()?, count) {
            Ok(picked) => {
                let chosen = |i: &usize| units.get(*i).cloned();
                return Ok((
                    picked.iter().filter_map(chosen).collect(),
                    picked.contains(&units.len()),
                ));
            }
            Err(why) => println!("{why}"),
        }
    }
}

/// Zero-based picks from an answer over `count` numbered rows.
fn picks(answer: &str, count: usize) -> Result<Vec<usize>, String> {
    let answer = answer.trim();
    if answer.eq_ignore_ascii_case("all") {
        return Ok((0..count).collect());
    }
    let mut out = Vec::new();
    for word in answer.split([' ', ',']).filter(|w| !w.is_empty()) {
        let (from, to) = word.split_once('-').unwrap_or((word, word));
        match (from.parse::<usize>(), to.parse::<usize>()) {
            (Ok(from), Ok(to)) if 1 <= from && from <= to && to <= count => {
                out.extend(from - 1..to);
            }
            _ => return Err(format!("{word:?} is not a number from 1 to {count}")),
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
        assert_eq!(picks("\n", 5), Ok(vec![]));
        assert_eq!(picks("3 1,1\n", 5), Ok(vec![0, 2]));
        assert_eq!(picks("2-4", 5), Ok(vec![1, 2, 3]));
        assert_eq!(picks("ALL", 2), Ok(vec![0, 1]));
        for bad in [
            "0",
            "6",
            "4-2",
            "y",
            "1 x",
            "-3",
            "2-9999999999999999999999",
        ] {
            assert!(picks(bad, 5).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_question_only_offers_what_there_is() {
        assert_eq!(
            question(3, 34),
            "Restart now? y = the 3 helpers, p = pick from 34, enter = later: "
        );
        assert_eq!(
            question(0, 1),
            "Restart now? p = pick from 1, enter = later: "
        );
    }

    #[test]
    fn a_name_works_without_its_suffix_and_an_unknown_one_stops_it() {
        let units = [StaleUnit {
            unit: "pipewire.service".into(),
            scope: crate::analyzer::services::UnitScope::User,
            processes: Vec::new(),
            files: Vec::new(),
            session_critical: false,
        }];
        let ask = |names: &[&str]| {
            named(
                &units,
                &names.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(ask(&["pipewire"]).unwrap().len(), 1);
        assert!(ask(&["pipewire.service", "sddm"]).is_err());
    }
}
