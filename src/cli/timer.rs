//! `paclens timer on|off|status`: the systemd user timer, without copying
//! files by hand (#88). paclens stays a program that runs and ends (design
//! §5); systemd does the waiting.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::cli::filter::SourceFilter;
use crate::cli::output::Kind;
use crate::config::Config;
use crate::config::schema::Notifications;
use crate::providers::{CommandRunner, SystemCommandRunner};
use crate::{executor, scanner};

#[derive(Debug, clap::Subcommand)]
pub enum TimerCommand {
    /// Write and start the timer. Without --update it only checks.
    On {
        /// Also install updates, for sources that need no password and ask
        /// nothing. pacman and the AUR are never updated this way.
        #[arg(long)]
        update: bool,
        /// Time between runs: 30min, 1h, 1d.
        #[arg(long, value_name = "TIME", default_value = "1h", value_parser = parse_every)]
        every: String,
        #[command(flatten)]
        filter: SourceFilter,
    },
    /// Stop the timer and remove its files.
    Off,
    /// Show whether it is on, what it runs and when.
    Status,
}

const SERVICE: &str = "paclens.service";
const TIMER: &str = "paclens.timer";
/// First line of both files: what `on` replaces and `off` removes.
const MARK: &str = "# Written by `paclens timer on`; `paclens timer off` removes it.\n";

fn parse_every(text: &str) -> Result<String, String> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = &text[digits.len()..];
    let some = digits.parse::<u32>().is_ok_and(|n| n > 0);
    if some && ["min", "h", "d"].contains(&unit) {
        Ok(text.to_string())
    } else {
        Err("expected a number and min, h or d, like 30min or 1d".into())
    }
}

/// A double-quoted value for a unit file, with systemd's `%` specifiers and
/// the quoting characters escaped.
fn quoted(text: &str) -> String {
    let text = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{text}\"")
}

/// The service and the timer. `PATH` is written down because systemd's own
/// does not have `~/.cargo/bin` and the like, where half the sources live.
fn units(exe: &str, path: &str, every: &str, args: &[String]) -> (String, String) {
    let exe = quoted(exe).replace('$', "$$");
    let args: String = args.iter().map(|a| format!(" {a}")).collect();
    let service = format!(
        "{MARK}[Unit]\nDescription=paclens background run\n\n[Service]\nType=oneshot\n\
         RuntimeDirectory=paclens-checkupdates\n\
         Environment=CHECKUPDATES_DB=%t/paclens-checkupdates\n\
         Environment={}\nExecStart={exe} background{args}\n",
        quoted(&format!("PATH={path}")),
    );
    let timer = format!(
        "{MARK}[Unit]\nDescription=Run paclens in the background every {every}\n\n[Timer]\n\
         OnStartupSec=5min\nOnUnitInactiveSec={every}\nRandomizedDelaySec=5min\n\n\
         [Install]\nWantedBy=timers.target\n"
    );
    (service, timer)
}

fn unit_dir() -> anyhow::Result<PathBuf> {
    let dirs = directories::BaseDirs::new().context("no home directory")?;
    Ok(dirs.config_dir().join("systemd/user"))
}

/// Files with these names that paclens did not write are somebody's own.
fn check_ours(dir: &Path) -> anyhow::Result<()> {
    for name in [SERVICE, TIMER] {
        let path = dir.join(name);
        match std::fs::read_to_string(&path) {
            Ok(text) if !text.starts_with(MARK) => anyhow::bail!(
                "{} was not written by `paclens timer`; move it away first",
                path.display()
            ),
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(err).with_context(|| format!("could not read {}", path.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

fn systemctl(runner: &dyn CommandRunner, args: &[&str]) -> anyhow::Result<String> {
    let args = [&["--user"], args].concat();
    let out = runner
        .run("systemctl", &args)
        .context("could not run systemctl")?;
    anyhow::ensure!(
        out.exit_code == 0,
        "systemctl {} failed: {}",
        args.join(" "),
        out.stderr.trim()
    );
    Ok(out.stdout)
}

fn on(
    runner: &dyn CommandRunner,
    dir: &Path,
    (service, timer): (String, String),
) -> anyhow::Result<()> {
    check_ours(dir)?;
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(SERVICE), service)?;
    std::fs::write(dir.join(TIMER), timer)?;
    systemctl(runner, &["daemon-reload"])?;
    systemctl(runner, &["enable", TIMER])?;
    // Not `enable --now`: a timer already running keeps its old interval.
    systemctl(runner, &["restart", TIMER])?;
    Ok(())
}

fn off(runner: &dyn CommandRunner, dir: &Path) -> anyhow::Result<bool> {
    check_ours(dir)?;
    if !dir.join(TIMER).exists() {
        return Ok(false);
    }
    // The files go only once nothing runs from them.
    systemctl(runner, &["disable", "--now", TIMER])?;
    for name in [TIMER, SERVICE] {
        match std::fs::remove_file(dir.join(name)) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
            _ => {}
        }
    }
    systemctl(runner, &["daemon-reload"])?;
    Ok(true)
}

pub fn run(config: &Config, command: &TimerCommand) -> anyhow::Result<()> {
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let dir = unit_dir()?;
    match command {
        TimerCommand::On {
            update,
            every,
            filter,
        } => {
            anyhow::ensure!(
                *update || filter.to_args().is_empty(),
                Kind::Usage.stop("--only and --disable choose what --update installs")
            );
            let mut args = Vec::new();
            let mut commands = Vec::new();
            if *update {
                let mut scan = scanner::detect_sources(&runner, config);
                let known: Vec<&str> = scan.sources.iter().map(|s| s.id.as_str()).collect();
                filter.check(&known)?;
                scanner::check_npm(&mut scan, &runner);
                let tool = executor::sudo::detect(config);
                let plan = super::update::unattended_plan(&scan, filter, tool);
                anyhow::ensure!(
                    !plan.is_empty(),
                    "none of these sources can update without you; pacman and the AUR never do"
                );
                commands.extend(
                    plan.steps
                        .iter()
                        .map(|s| crate::format::display_command(&s.command)),
                );
                // The sources shown now and no others: one installed later
                // needs its own yes.
                let mut only: Vec<String> = Vec::new();
                for step in &plan.steps {
                    if !only.iter().any(|id| id == step.source_id.as_str()) {
                        only.push(step.source_id.to_string());
                    }
                }
                args.extend(["--update".to_string(), "--only".into(), only.join(",")]);
            }
            args.extend(config.file_args().iter().map(|a| match a.as_str() {
                "--config" => a.clone(),
                path => quoted(path).replace('$', "$$"),
            }));
            let exe = std::env::current_exe().context("could not find paclens itself")?;
            let exe = exe.to_str().context("the path to paclens is not UTF-8")?;
            let path = std::env::var("PATH").unwrap_or_default();
            anyhow::ensure!(
                !path.contains('\n') && !exe.contains('\n') && !args.concat().contains('\n'),
                "PATH, or the path of paclens or its config, has a line break in it"
            );
            if !commands.is_empty() {
                println!("runs these when they have something to update:");
                for command in commands {
                    println!("  {command}");
                }
                println!("pacman and the AUR stay yours to run.");
                if !config.update.pre_commands.is_empty() {
                    println!("Your pre_commands run first; one that needs a password stops it.");
                }
            }
            on(&runner, &dir, units(exe, &path, every, &args))?;
            println!("on: checks for updates every {every}");
            if config.general.notifications == Notifications::Never {
                println!(
                    "It will not notify you: set notifications = \"on_updates\" under [general]."
                );
            }
        }
        TimerCommand::Off => {
            println!(
                "{}",
                if off(&runner, &dir)? {
                    "off"
                } else {
                    "already off"
                }
            );
        }
        TimerCommand::Status => {
            let Ok(service) = std::fs::read_to_string(dir.join(SERVICE)) else {
                println!("off — `paclens timer on` starts it");
                return Ok(());
            };
            let runs = service.lines().find_map(|l| l.strip_prefix("ExecStart="));
            println!("runs: {}", runs.unwrap_or("unknown"));
            print!(
                "{}",
                systemctl(&runner, &["list-timers", "--all", "--no-pager", TIMER])?
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paclens-timer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn systemd() -> MockRunner {
        MockRunner::new()
            .with("systemctl --user daemon-reload", "", 0)
            .with("systemctl --user enable paclens.timer", "", 0)
            .with("systemctl --user restart paclens.timer", "", 0)
            .with("systemctl --user disable --now paclens.timer", "", 0)
    }

    #[test]
    fn units_carry_the_path_the_interval_and_the_flags() {
        let args = ["--update".to_string(), "--only".into(), "uv,cargo".into()];
        let (service, timer) = units("/opt/my apps/100%/p$x", "/a:/b \"c\"", "30min", &args);
        assert!(
            service.contains(
                "ExecStart=\"/opt/my apps/100%%/p$$x\" background --update --only uv,cargo\n"
            ),
            "{service}"
        );
        assert!(
            service.contains("Environment=\"PATH=/a:/b \\\"c\\\"\"\n"),
            "{service}"
        );
        assert!(timer.contains("OnUnitInactiveSec=30min\n"), "{timer}");
        // Its own checkupdates database, so it cannot race one you started.
        assert!(service.contains("RuntimeDirectory=paclens-checkupdates\n"));
        assert!(service.contains("Environment=CHECKUPDATES_DB=%t/paclens-checkupdates\n"));
        assert!(service.starts_with(MARK) && timer.starts_with(MARK));
    }

    #[test]
    fn on_then_off_leaves_nothing_behind() {
        let dir = dir("roundtrip");
        on(&systemd(), &dir, units("/p", "/bin", "1h", &[])).unwrap();
        assert!(dir.join(TIMER).exists() && dir.join(SERVICE).exists());
        on(&systemd(), &dir, units("/p", "/bin", "1d", &[])).unwrap();
        let timer = std::fs::read_to_string(dir.join(TIMER)).unwrap();
        assert!(timer.contains("OnUnitInactiveSec=1d"), "{timer}");
        assert!(off(&systemd(), &dir).unwrap());
        assert!(!dir.join(TIMER).exists() && !dir.join(SERVICE).exists());
        assert!(!off(&systemd(), &dir).unwrap(), "already off");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn somebody_elses_unit_is_never_replaced_or_removed() {
        let dir = dir("foreign");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(TIMER), "[Timer]\n").unwrap();
        assert!(on(&systemd(), &dir, units("/p", "/bin", "1h", &[])).is_err());
        assert!(off(&systemd(), &dir).is_err());
        let kept = std::fs::read_to_string(dir.join(TIMER)).unwrap();
        assert_eq!(kept, "[Timer]\n");
        assert!(!dir.join(SERVICE).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_timer_that_would_not_stop_keeps_its_files() {
        let dir = dir("stuck");
        on(&systemd(), &dir, units("/p", "/bin", "1h", &[])).unwrap();
        let broken = MockRunner::new().with("systemctl --user disable --now paclens.timer", "", 1);
        assert!(off(&broken, &dir).is_err());
        assert!(dir.join(TIMER).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn intervals_are_a_number_and_a_unit() {
        for good in ["30min", "1h", "7d"] {
            assert_eq!(parse_every(good).as_deref(), Ok(good));
        }
        for bad in ["", "h", "0h", "1", "1w", "-1h", "1h\nUser=x", "1 h"] {
            assert!(parse_every(bad).is_err(), "{bad:?}");
        }
    }
}
