//! `paclens restart [UNIT…]`: restart services that still run files an upgrade
//! replaced. Also what `paclens update --restart-services` ends with.
//! Nothing is picked for the user: a stale service can be the app they work in.

use std::io::Write;

use crate::analyzer::StaleUnit;
use crate::cli::style::Styles;
use crate::config::Config;
use crate::executor::{self, UpdateLog};
use crate::{planner, scanner};

pub fn run(
    config: &Config,
    names: &[String],
    stdin_is_tty: bool,
    s: &Styles,
) -> anyhow::Result<()> {
    anyhow::ensure!(stdin_is_tty, "restart needs a terminal to ask on");
    let (units, kept) = scanner::restartable_units();
    let tool = executor::sudo::detect(config);
    let system = tool.is_some() && crate::providers::binary_on_path("checkservices");
    let (picked, system) = if names.is_empty() {
        ask(&units, &kept, system, s)?
    } else {
        (named(&units, names)?, false)
    };
    let plan = planner::plan_restart(&picked, system);
    if plan.is_empty() {
        println!("nothing restarted");
        return Ok(());
    }
    let mut log = UpdateLog::open_default()?;
    let report = executor::execute(&plan, &executor::InteractiveRunner, &mut log, tool);
    super::update::outcome(&report, &config.update.for_removal())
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

fn ask(
    units: &[StaleUnit],
    kept: &[String],
    system: bool,
    s: &Styles,
) -> anyhow::Result<(Vec<StaleUnit>, bool)> {
    let count = units.len() + usize::from(system);
    if units.is_empty() {
        println!("no service of yours that can be restarted runs replaced files");
    } else {
        println!("{}", s.title("these still run files an upgrade replaced"));
    }
    for (i, u) in units.iter().enumerate() {
        let running = s.dim(&format!("({})", u.processes.join(", ")));
        println!("  {:>2}  {} {running}", i + 1, u.unit);
    }
    if system {
        let what = s.dim("(sudo checkservices: lists them, then asks)");
        println!("  {count:>2}  system services {what}");
    }
    if !kept.is_empty() {
        println!("{}", s.dim(&planner::kept_note(kept)));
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
