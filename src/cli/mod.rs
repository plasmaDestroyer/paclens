//! CLI entry: argument parsing, the init sequence, and subcommand dispatch.

mod auto;
mod cleanup;
pub(crate) mod filter;
pub(crate) mod history;
pub(crate) mod install;
mod migrate;
pub(crate) mod output;
mod overlaps;
pub(crate) mod pacman;
pub(crate) mod preview;
mod restart;
mod status;
pub mod style;
mod timer;
pub(crate) mod transcript;
mod unattended;
mod update;
mod why;

use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{ArgAction, CommandFactory, Parser, Subcommand};

use crate::config;
use crate::config::ColorTheme;
use crate::logging;
use crate::tui;

use filter::SourceFilter;
use output::{Kind, OutputFormat};
use preview::Caller;
use style::Styles;

/// A TUI-first pacman + Flatpak inspection and update tool for Arch Linux.
#[derive(Debug, Parser)]
#[command(
    name = "paclens",
    version,
    // Spelled out rather than taken from the Cargo manifest. The manifest
    // description also serves the crates.io listing, where it has to say that
    // this is a binary and not a library — a sentence that means nothing in
    // `--help`.
    about = "See and update everything installed on Arch Linux, from one place.",
    long_about = None,
    disable_version_flag = true
)]
pub struct Cli {
    /// Print version and exit.
    #[arg(short = 'v', long = "version", action = ArgAction::Version)]
    version: Option<bool>,

    /// Force a re-scan, ignoring the cache.
    #[arg(long, global = true)]
    pub refresh: bool,

    /// Disable colored output and use ASCII box drawing.
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,

    /// Enable debug-level logging to stderr and the log file.
    #[arg(long, global = true)]
    pub debug: bool,

    /// Use an alternate config file.
    #[arg(long, value_name = "PATH", global = true)]
    pub config: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Open the TUI (default when no subcommand is given).
    Ui,
    /// Check once and notify, as the timer does.
    Background {
        /// Also install updates that need no password and ask nothing.
        #[arg(long)]
        update: bool,
        #[command(flatten)]
        filter: SourceFilter,
    },
    /// Check, or update, on a schedule: a systemd user timer.
    Timer {
        #[command(subcommand)]
        action: timer::TimerCommand,
    },
    /// Print what is installed and what has updates.
    Status {
        /// One line for status bars: the cached update count. Exit 0 up to
        /// date, 1 updates pending, 2 unknown. Never scans.
        #[arg(long, conflicts_with = "format")]
        check: bool,
        /// Output format (JSON implies --no-color).
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,

        #[command(flatten)]
        filter: SourceFilter,
    },
    /// Update all sources, or the ones --only / --disable pick.
    #[command(group = clap::ArgGroup::new("answers").args(["dry_run", "unattended"]).multiple(true))]
    Update {
        /// Only these: a source (`flatpak`), or packages in one
        /// (`uv:ruff,black`). Not for pacman or AUR packages, which only
        /// update together.
        #[arg(value_name = "SOURCE[:PACKAGE,...]", conflicts_with_all = ["only", "disable"])]
        targets: Vec<String>,
        /// Print the plan without executing anything.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        filter: SourceFilter,
        /// Run the sources that ask no questions at the same time, while
        /// pacman and the AUR helper take the terminal in turn.
        #[arg(long)]
        parallel: bool,
        /// Full auto: answer pacman's and paru's "Proceed with installation?"
        /// with yes, after a warning. Anything else still waits for you.
        #[arg(long)]
        auto: bool,
        /// Just run every command in this terminal, one after another: no
        /// live view, no password up front, no report.
        #[arg(long, conflicts_with_all = ["dry_run", "parallel", "auto"])]
        raw: bool,
        /// Nobody is here: answer only what full auto answers, and end with
        /// exit 3 where a person is needed. Off until `unattended = true`
        /// under [update]. Leaves the AUR out.
        #[arg(long, conflicts_with_all = ["parallel", "auto", "raw"])]
        unattended: bool,
        /// Set by `--auto` on the run it starts.
        #[arg(long, hide = true, value_name = "FILE")]
        auto_session: Option<std::path::PathBuf>,
        #[command(flatten)]
        caller: Caller,
        /// How `--dry-run` and `--unattended` answer (JSON implies --no-color).
        #[arg(long, value_enum, default_value_t = OutputFormat::Text, requires = "answers")]
        format: OutputFormat,
    },
    /// Look for packages in every source.
    Search {
        /// What to look for: a name, or words from the description.
        #[arg(required = true, value_name = "WORD")]
        words: Vec<String>,
        /// How many to show.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[command(flatten)]
        filter: SourceFilter,
        /// Output format (JSON implies --no-color).
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Install packages. Asks which one when several sources have it.
    Install {
        /// A name, or `SOURCE:NAME` (`aur:paru`, `flatpak:org.gimp.GIMP`).
        #[arg(required = true, value_name = "[SOURCE:]PACKAGE")]
        packages: Vec<String>,
        /// Print the commands without running them.
        #[arg(long)]
        dry_run: bool,
        /// Update the system in the same go. On by itself while updates are
        /// pending: one new package ahead of the rest can break things.
        #[arg(long)]
        upgrade: bool,
        #[command(flatten)]
        caller: Caller,
        /// How `--dry-run` answers (JSON implies --no-color).
        #[arg(long, value_enum, default_value_t = OutputFormat::Text, requires = "dry_run")]
        format: OutputFormat,
    },
    /// Build AUR packages again, after a library they use changed.
    Rebuild {
        /// The packages to rebuild.
        #[arg(required = true, value_name = "PACKAGE")]
        packages: Vec<String>,
    },
    /// Restart services that still run files an upgrade replaced.
    ///
    /// Lists them and asks which. The ones that would end your session are
    /// left out.
    Restart {
        /// Restart just these, without asking.
        #[arg(value_name = "UNIT")]
        units: Vec<String>,
        /// The last step of a full auto update: restart the few system
        /// helpers nobody notices, name the rest.
        #[arg(long, hide = true, conflicts_with = "units")]
        auto: bool,
    },
    /// Explain why a package is installed and what removing it affects.
    Why {
        /// The package name to explain.
        package: String,
        /// Output format (JSON implies --no-color).
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// List what is installed twice.
    Overlaps {
        /// Output format (JSON implies --no-color).
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Move an app's data between its native and Flatpak install.
    Migrate {
        /// The overlap to report on: display name, package name, or app id.
        package: String,
        /// Migration direction (default: toward the likely-primary side).
        #[arg(long, value_enum, value_name = "SIDE")]
        to: Option<MigrateTarget>,
        /// Execute the copy plan (backup, then cp -aT; asks y/N first).
        #[arg(long)]
        run: bool,
    },
    /// List orphans, caches and leftovers. Removes nothing.
    Cleanup {
        /// List every orphan, runtime and file instead of the largest few.
        #[arg(long)]
        all: bool,
        /// Output format (JSON implies --no-color).
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// What past upgrades changed, from pacman's own log.
    History {
        /// One package's history instead of the runs.
        #[arg(long, value_name = "NAME")]
        package: Option<String>,
        /// How many runs to list.
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
    /// Show the last pacman run as pacman printed it.
    Transcript {
        /// Print the last run's failure as a prompt to paste into an AI chat.
        /// Nothing is sent.
        #[arg(long)]
        prompt: bool,
    },
    /// Print how an AI agent should use paclens: a skill file.
    Skill,
    /// Run `pacman -S…` under the live view.
    ///
    /// Installs and upgrades only. Everything after `pacman` goes to pacman
    /// untouched.
    #[command(disable_help_flag = true)]
    Pacman,
}

impl Command {
    /// The name in the JSON of the commands that have one.
    fn name(&self) -> &'static str {
        match self {
            Command::Status { .. } => "status",
            Command::Search { .. } => "search",
            Command::Update { .. } => "update",
            Command::Install { .. } => "install",
            Command::Why { .. } => "why",
            Command::Overlaps { .. } => "overlaps",
            Command::Cleanup { .. } => "cleanup",
            _ => "paclens",
        }
    }

    fn wants_json(&self) -> bool {
        matches!(
            self,
            Command::Status {
                format: OutputFormat::Json,
                ..
            } | Command::Search {
                format: OutputFormat::Json,
                ..
            } | Command::Update {
                format: OutputFormat::Json,
                ..
            } | Command::Install {
                format: OutputFormat::Json,
                ..
            } | Command::Why {
                format: OutputFormat::Json,
                ..
            } | Command::Overlaps {
                format: OutputFormat::Json
            } | Command::Cleanup {
                format: OutputFormat::Json,
                ..
            }
        )
    }
}

/// `--to` values for `migrate`, mapped onto the model's `Direction`.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum MigrateTarget {
    Flatpak,
    Native,
}

impl From<MigrateTarget> for crate::model::Direction {
    fn from(t: MigrateTarget) -> Self {
        match t {
            MigrateTarget::Flatpak => crate::model::Direction::ToFlatpak,
            MigrateTarget::Native => crate::model::Direction::ToNative,
        }
    }
}

/// `--config` as it is passed on: absolute, and UTF-8 like any command shown.
fn config_path(path: &std::path::Path) -> anyhow::Result<String> {
    std::path::absolute(path)?
        .into_os_string()
        .into_string()
        .map_err(|path| anyhow::anyhow!("the path to the config is not UTF-8: {path:?}"))
}

/// Parse args, load config, initialize logging, and dispatch.
pub fn run() -> ExitCode {
    let (argv, pacman_args) = split_pacman(std::env::args_os().collect());
    let mut cli = match Cli::try_parse_from(&argv) {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            if let Some(command) = asks_for_json(&argv).filter(|_| err.use_stderr()) {
                let text = err.render().to_string();
                let first = text.lines().next().unwrap_or_default();
                let why = Kind::Usage.stop(first.trim_start_matches("error: "));
                print_json_error(&command, &why);
            }
            return ExitCode::from(err.exit_code() as u8);
        }
    };
    let json = cli
        .command
        .as_ref()
        .filter(|c| c.wants_json())
        .map(Command::name);
    cli.no_color |= cli.command.as_ref().is_some_and(Command::wants_json);
    cli.no_color |= no_color_requested(std::env::var_os("NO_COLOR"));
    let stderr_tty = std::io::stderr().is_terminal();

    // Until the config is loaded we don't know the theme, so assume the default
    // for any early error. Color is still gated on --no-color and the TTY check.
    let early = Ending {
        styles: Styles::resolve(cli.no_color, ColorTheme::Dark, stderr_tty),
        json,
    };

    let loaded = match config::load(cli.config.as_deref()) {
        Ok(loaded) => loaded,
        Err(err) => {
            return report(Err(err), &early);
        }
    };
    let mut config = loaded.config;
    // Every paclens this one starts gets the same file, or none starts.
    config.file = match cli.config.as_deref().map(config_path).transpose() {
        Ok(file) => file,
        Err(err) => {
            return report(Err(err), &early);
        }
    };
    let config = config;
    let end = Ending {
        styles: Styles::resolve(cli.no_color, config.general.color_theme(), stderr_tty),
        json,
    };
    let err_styles = &end.styles;
    for key in &loaded.unknown_keys {
        eprintln!(
            "{} unknown config key ignored: {key}",
            err_styles.warn("warning:")
        );
    }
    for warning in config.validation_warnings() {
        eprintln!("{} {warning}", err_styles.warn("warning:"));
    }

    // design §13 2026-12-21: only commands that change the system refuse to
    // run without a log; everything else carries on with a warning.
    if let Err(err) = logging::init(&config, cli.debug) {
        if matches!(
            cli.command,
            Some(
                Command::Update { .. }
                    | Command::Install { .. }
                    | Command::Rebuild { .. }
                    | Command::Restart { .. }
                    | Command::Background { update: true, .. }
                    | Command::Pacman
            )
        ) {
            return report(Err(err.context("failed to initialize logging")), &end);
        }
        eprintln!("{} logging disabled: {err:#}", err_styles.warn("warning:"));
    }

    // The actual config file in use, for cache invalidation on config changes.
    let config_path = cli
        .config
        .clone()
        .or_else(|| config::default_config_path().ok());

    let command = cli.command.unwrap_or(Command::Ui);
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        ?command,
        "paclens starting"
    );

    match command {
        Command::Skill => {
            print!("{}", include_str!("../../skills/paclens/SKILL.md"));
            ExitCode::SUCCESS
        }
        Command::Ui => report(
            tui::run(&config, cli.refresh, config_path.as_deref(), cli.no_color),
            &end,
        ),
        Command::Background { update, filter } => {
            report(status::background(&config, update.then_some(&filter)), &end)
        }
        Command::Timer { action } => report(timer::run(&config, &action), &end),
        Command::Search {
            words,
            limit,
            filter,
            format,
        } => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            report(
                install::search(&config, &words, limit, &filter, format, &out_styles),
                &end,
            )
        }
        Command::Install {
            packages,
            dry_run,
            upgrade,
            caller,
            format,
        } => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            let options = install::Options {
                dry_run,
                upgrade,
                caller,
                format,
                stdin_is_tty: std::io::stdin().is_terminal(),
            };
            report(
                install::run(&config, &packages, &options, &out_styles),
                &end,
            )
        }
        Command::Rebuild { packages } => report(
            update::rebuild(&config, &packages, std::io::stdin().is_terminal()),
            &end,
        ),
        Command::Restart { units, auto } => {
            let styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            let done = if auto {
                restart::auto(&config, &styles)
            } else {
                let tty = std::io::stdin().is_terminal();
                restart::run(&config, &units, tty, &styles)
            };
            report(done, &end)
        }
        Command::Status {
            check: true,
            filter,
            ..
        } => status::check(&config, &filter),
        Command::Status {
            check: false,
            filter,
            format,
        } => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            report(
                status::run(
                    &config,
                    cli.refresh,
                    config_path.as_deref(),
                    &filter,
                    format,
                    &out_styles,
                ),
                &end,
            )
        }
        Command::Update {
            targets,
            dry_run,
            filter,
            parallel,
            auto,
            raw,
            unattended,
            auto_session,
            caller,
            format,
        } => {
            if unattended {
                let styles = Styles::resolve(
                    cli.no_color,
                    config.general.color_theme(),
                    std::io::stdout().is_terminal(),
                );
                let options = unattended::Options {
                    filter: &filter,
                    targets: &targets,
                    dry_run,
                    caller,
                    format,
                };
                return report(unattended::run(&config, &options, &styles), &end);
            }
            let stdin_is_tty = std::io::stdin().is_terminal();
            if (auto || config.update.auto_answer)
                && !dry_run
                && !raw
                && auto_session.is_none()
                && stdin_is_tty
            {
                if std::io::stdout().is_terminal() {
                    return match auto::relay() {
                        Ok(code) => ExitCode::from(code),
                        Err(err) => report(Err(err), &end),
                    };
                }
                eprintln!(
                    "{} full auto is off: the output is not a terminal",
                    err_styles.warn("warning:")
                );
            }
            // A preview shows the step too, without the relay above.
            let full_auto =
                auto_session.is_some() || dry_run && (auto || config.update.auto_answer);
            let restarts = config.update.restarts_itself(full_auto) && !raw;
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            report(
                update::run(
                    &config,
                    dry_run,
                    &filter,
                    &targets,
                    update::Mode {
                        parallel,
                        auto_asked: auto,
                        auto: auto_session,
                        raw,
                        restarts,
                        caller,
                        format,
                    },
                    stdin_is_tty,
                    &out_styles,
                ),
                &end,
            )
        }
        Command::Why { package, format } => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            report(
                why::run(
                    &config,
                    cli.refresh,
                    config_path.as_deref(),
                    &package,
                    format,
                    &out_styles,
                ),
                &end,
            )
        }
        Command::Overlaps { format } => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            report(
                overlaps::run(
                    &config,
                    cli.refresh,
                    config_path.as_deref(),
                    format,
                    &out_styles,
                ),
                &end,
            )
        }
        Command::Migrate { package, to, run } => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            report(
                migrate::run(
                    &config,
                    cli.refresh,
                    config_path.as_deref(),
                    &package,
                    to.map(Into::into),
                    run,
                    std::io::stdin().is_terminal(),
                    &out_styles,
                ),
                &end,
            )
        }
        Command::History { package, limit } => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            report(history::run(package.as_deref(), limit, &out_styles), &end)
        }
        Command::Cleanup { all, format } => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            report(
                cleanup::run(
                    &config,
                    cli.refresh,
                    config_path.as_deref(),
                    all,
                    format,
                    &out_styles,
                ),
                &end,
            )
        }
        Command::Pacman => {
            let out_styles = Styles::resolve(
                cli.no_color,
                config.general.color_theme(),
                std::io::stdout().is_terminal(),
            );
            // Passed on untouched or not at all: a lossy copy of a path is
            // another path.
            let args: Result<Vec<String>, _> =
                pacman_args.into_iter().map(OsString::into_string).collect();
            let result = match args {
                Ok(args) if matches!(args.as_slice(), [a] if a == "-h" || a == "--help") => {
                    let mut cli = Cli::command();
                    cli.build();
                    match cli.find_subcommand_mut("pacman") {
                        Some(pacman) => pacman.print_long_help().map_err(Into::into),
                        None => Ok(()),
                    }
                }
                Ok(args) => {
                    pacman::run(&config, &args, std::io::stdin().is_terminal(), &out_styles)
                }
                Err(arg) => Err(anyhow::anyhow!(
                    "refused: argument {arg:?} is not UTF-8 — run pacman directly for this"
                )),
            };
            report(result, &end)
        }
        Command::Transcript { prompt: true } => {
            let scan = crate::scanner::cache::Cache::locate(&config).and_then(|c| c.read());
            report(
                transcript::prompt(scan.ok().flatten().as_ref()).and_then(|text| {
                    let text = text.context("the last run did not fail")?;
                    print!("{text}");
                    Ok(())
                }),
                &end,
            )
        }
        Command::Transcript { prompt: false } => report(
            crate::scanner::cache::cache_dir().and_then(|dir| {
                let mut out = std::io::stdout();
                transcript::run(&dir, out.is_terminal(), &mut out)
            }),
            &end,
        ),
    }
}

/// Split `paclens [global flags] pacman <args>`: clap reads up to and
/// including `pacman`, and the rest goes to pacman untouched. clap alone
/// would read `paclens pacman --config /x -Syu` as paclens's own `--config`.
fn split_pacman(argv: Vec<OsString>) -> (Vec<OsString>, Vec<OsString>) {
    let mut i = 1;
    while let Some(a) = argv.get(i).and_then(|a| a.to_str()) {
        match a {
            "pacman" => {
                let mut argv = argv;
                let rest = argv.split_off(i + 1);
                return (argv, rest);
            }
            "--no-color" | "--debug" | "--refresh" => i += 1,
            "--config" => i += 2,
            _ if a.starts_with("--config=") => i += 1,
            _ => break,
        }
    }
    (argv, Vec::new())
}

/// The `NO_COLOR` convention (no-color.org): set and non-empty means no colour.
fn no_color_requested(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}

/// How a command that failed says so.
struct Ending {
    styles: Styles,
    /// The command's name, when it was asked for JSON.
    json: Option<&'static str>,
}

/// Map a fallible handler to an exit code ([`Kind`]), printing the error
/// chain on failure. A JSON reader gets its one object either way.
fn report(result: anyhow::Result<()>, end: &Ending) -> ExitCode {
    let Err(err) = result else {
        return ExitCode::SUCCESS;
    };
    let stop = err.downcast_ref::<output::Stop>();
    if !stop.is_some_and(|s| s.said) {
        eprintln!("{} {err:#}", end.styles.error("error:"));
        if let Some(command) = end.json {
            print_json_error(command, &err);
        }
    }
    ExitCode::from(stop.map_or(Kind::Failed, |s| s.kind) as u8)
}

fn print_json_error(command: &str, err: &anyhow::Error) {
    if let Ok(json) = output::json_error(command, err) {
        print!("{json}");
    }
}

/// Which command was asked for JSON, in words clap could not read.
fn asks_for_json(argv: &[OsString]) -> Option<String> {
    let words: Vec<&str> = argv.iter().skip(1).filter_map(|a| a.to_str()).collect();
    let json =
        words.contains(&"--format=json") || words.windows(2).any(|w| w == ["--format", "json"]);
    let known = |w: &&&str| Cli::command().find_subcommand(w).is_some();
    json.then(|| {
        words
            .iter()
            .find(known)
            .map_or("paclens", |w| w)
            .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wants_json_only_for_the_four_json_commands() {
        for args in [
            vec!["status"],
            vec!["why", "firefox"],
            vec!["overlaps"],
            vec!["cleanup"],
        ] {
            for format in ["text", "json"] {
                let cli = Cli::try_parse_from(
                    [vec!["paclens"], args.clone(), vec!["--format", format]].concat(),
                )
                .unwrap();
                assert_eq!(
                    cli.command.unwrap().wants_json(),
                    format == "json",
                    "{args:?} {format}"
                );
            }
            let cli = Cli::try_parse_from([vec!["paclens"], args].concat()).unwrap();
            assert!(!cli.command.unwrap().wants_json(), "default is text");
        }
        for args in [
            vec!["ui"],
            vec!["update"],
            vec!["migrate", "firefox"],
            vec!["history"],
            vec!["pacman"],
            vec!["transcript"],
        ] {
            let cli = Cli::try_parse_from([vec!["paclens"], args].concat()).unwrap();
            assert!(!cli.command.unwrap().wants_json());
        }
    }

    #[test]
    fn format_is_limited_to_four_commands_and_conflicts_with_check() {
        for args in [
            vec!["status"],
            vec!["why", "firefox"],
            vec!["overlaps"],
            vec!["cleanup"],
        ] {
            assert!(
                Cli::try_parse_from([vec!["paclens"], args, vec!["--format", "json"]].concat())
                    .is_ok()
            );
        }
        for args in [
            vec!["update"],
            vec!["migrate", "firefox"],
            vec!["history"],
            vec!["transcript"],
            vec!["ui"],
        ] {
            assert!(
                Cli::try_parse_from([vec!["paclens"], args, vec!["--format", "json"]].concat())
                    .is_err()
            );
        }
        let error =
            Cli::try_parse_from(["paclens", "status", "--check", "--format", "json"]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
        assert!(Cli::try_parse_from(["paclens", "status", "--format", "xml"]).is_err());
    }

    #[test]
    fn cli_definition_is_valid() {
        // Catches conflicting args, bad defaults, etc. at test time.
        Cli::command().debug_assert();
    }

    #[test]
    fn no_color_env_needs_a_non_empty_value() {
        assert!(no_color_requested(Some("1".into())));
        assert!(!no_color_requested(Some("".into())), "empty means unset");
        assert!(!no_color_requested(None));
    }

    fn split(args: &[&str]) -> (Cli, Vec<String>) {
        let (argv, rest) = split_pacman(args.iter().map(OsString::from).collect());
        let rest = rest.into_iter().map(|a| a.into_string().unwrap()).collect();
        (Cli::try_parse_from(argv).unwrap(), rest)
    }

    #[test]
    fn pacman_args_pass_through_untouched() {
        let (cli, args) = split(&["paclens", "pacman", "-S", "--needed", "foo"]);
        assert!(matches!(cli.command, Some(Command::Pacman)));
        assert_eq!(args, ["-S", "--needed", "foo"]);
    }

    #[test]
    fn pacman_args_after_subcommand_are_not_paclens_flags() {
        for a in [
            &["paclens", "pacman", "--config", "/x", "-Syu"][..],
            &["paclens", "pacman", "-Syu", "--config", "/x"][..],
        ] {
            let (cli, args) = split(a);
            assert!(cli.config.is_none(), "{a:?}");
            assert!(args.windows(2).any(|w| w == ["--config", "/x"]), "{a:?}");
        }
        let (_, args) = split(&["paclens", "pacman", "--help"]);
        assert_eq!(args, ["--help"]);
        let (cli, args) = split(&["paclens", "--no-color", "pacman", "-Syu"]);
        assert!(cli.no_color);
        assert_eq!(args, ["-Syu"]);
        let (cli, args) = split(&["paclens", "--config", "/c", "pacman", "-Syu"]);
        assert_eq!(cli.config.as_deref(), Some(std::path::Path::new("/c")));
        assert_eq!(args, ["-Syu"]);
    }

    #[test]
    fn pacman_as_a_value_is_not_the_subcommand() {
        let (argv, rest) = split_pacman(
            ["paclens", "why", "pacman"]
                .iter()
                .map(OsString::from)
                .collect(),
        );
        assert_eq!(argv.len(), 3);
        assert!(rest.is_empty());
    }

    #[test]
    fn no_subcommand_means_ui() {
        let cli = Cli::try_parse_from(["paclens"]).unwrap();
        assert!(cli.command.is_none());
    }

    #[test]
    fn global_flags_parse_before_subcommand() {
        let cli = Cli::try_parse_from(["paclens", "--refresh", "--debug", "status"]).unwrap();
        assert!(cli.refresh);
        assert!(cli.debug);
        assert!(matches!(cli.command, Some(Command::Status { .. })));
    }

    #[test]
    fn update_flags_parse() {
        let cli =
            Cli::try_parse_from(["paclens", "update", "--dry-run", "--source", "pacman"]).unwrap();
        match cli.command {
            Some(Command::Update {
                dry_run,
                filter,
                parallel,
                ..
            }) => {
                assert!(dry_run);
                assert_eq!(filter.only, ["pacman"], "--source is --only's old name");
                assert!(!parallel, "sequential unless asked");
            }
            other => panic!("expected update, got {other:?}"),
        }
    }

    fn filter_of(args: &[&str]) -> Result<SourceFilter, clap::Error> {
        match Cli::try_parse_from(args)?.command {
            Some(Command::Update { filter, .. } | Command::Status { filter, .. }) => Ok(filter),
            other => panic!("expected update or status, got {other:?}"),
        }
    }

    #[test]
    fn only_and_disable_split_on_commas_on_update_status_and_check() {
        for cmd in [
            &["paclens", "update"][..],
            &["paclens", "status"],
            &["paclens", "status", "--check"],
        ] {
            let only = filter_of(&[cmd, &["--only", "pacman,flatpak"]].concat()).unwrap();
            assert_eq!(only.only, ["pacman", "flatpak"], "{cmd:?}");
            assert!(only.disable.is_empty());
            let off = filter_of(&[cmd, &["--disable", "aur"]].concat()).unwrap();
            assert_eq!(off.disable, ["aur"], "{cmd:?}");
            assert!(off.only.is_empty());
        }
    }

    #[test]
    fn only_and_disable_together_are_rejected() {
        for cmd in [
            &["paclens", "update"][..],
            &["paclens", "status", "--check"],
        ] {
            let err =
                filter_of(&[cmd, &["--only", "pacman", "--disable", "aur"]].concat()).unwrap_err();
            assert_eq!(
                err.kind(),
                clap::error::ErrorKind::ArgumentConflict,
                "{cmd:?}"
            );
            // --source is --only by another name, so it conflicts too.
            assert!(
                filter_of(&[cmd, &["--source", "pacman", "--disable", "aur"]].concat()).is_err()
            );
        }
    }

    #[test]
    fn parallel_is_opt_in() {
        let cli = Cli::try_parse_from(["paclens", "update", "--parallel"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Update { parallel: true, .. })
        ));
    }

    #[test]
    fn why_requires_a_package_argument() {
        assert!(Cli::try_parse_from(["paclens", "why"]).is_err());
        let cli = Cli::try_parse_from(["paclens", "why", "firefox"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Why { package, .. }) if package == "firefox"));
    }

    #[test]
    fn transcript_parses_with_no_arguments() {
        let cli = Cli::try_parse_from(["paclens", "transcript"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Transcript { prompt: false })
        ));
    }

    #[test]
    fn unknown_subcommand_is_rejected() {
        assert!(Cli::try_parse_from(["paclens", "frobnicate"]).is_err());
    }
}
