//! `paclens update [--dry-run] [--only|--disable <ids>] [--parallel]` — run every
//! source's update after one sudo prompt; the tools ask their own questions
//! (design §13, 2026-10-06). `--dry-run` prints the exact commands instead.
//!
//! The plan is built by the shared `crate::planner` and executed by the shared
//! `crate::executor`, so the CLI and the TUI can never disagree (P5).

use std::io::Write;
use std::path::PathBuf;

use crate::cli::output::{self, Kind, OutputFormat};
use crate::cli::preview::{self, Caller, Preview};
use crate::cli::style::Styles;
use crate::config::Config;
use crate::executor::record::Asked;
use crate::executor::{self, ExecutionReport, StepStatus, UpdateLog, full_auto};
use crate::model::{ActionPlan, ScanResult, SourceId};
use crate::providers::SystemCommandRunner;
use crate::update_view::live::ViewRunner;
use crate::update_view::render::wrap_words;
use crate::{planner, scanner};

/// How the plan runs.
#[derive(Default)]
pub struct Mode {
    pub parallel: bool,
    /// `--auto` was typed: a preview hands it on.
    pub auto_asked: bool,
    pub auto: Option<PathBuf>,
    /// The commands and nothing else: no view, no `sudo -v` first, no report.
    pub raw: bool,
    /// The run ends by restarting the quiet helpers instead of asking.
    pub restarts: bool,
    pub caller: Caller,
    pub format: OutputFormat,
}

pub fn run(
    config: &Config,
    dry_run: bool,
    filter: &crate::cli::filter::SourceFilter,
    targets: &[String],
    mode: Mode,
    stdin_is_tty: bool,
    styles: &Styles,
) -> anyhow::Result<()> {
    // Executing needs an interactive confirmation, so fail fast (before the
    // scan) when there is no terminal to ask on. Scripts get --dry-run.
    if !dry_run && !stdin_is_tty {
        return Err(Kind::NeedsPerson.stop(
            "update needs a terminal for the tools' own prompts — use --dry-run to preview",
        ));
    }

    let Mode {
        parallel,
        auto_asked,
        auto,
        raw,
        restarts,
        caller,
        format,
    } = mode;
    let asked = caller.asked();
    // Full auto starts this again: said once, where the run is.
    if let Some(who) = asked.who().filter(|_| format == OutputFormat::Text) {
        println!("{} {}", styles.warn("!"), styles.title(&who));
    }
    let parallel = (parallel || config.update.parallel) && !raw;
    let (only, picks) = crate::cli::filter::parse_targets(targets)?;
    let named = crate::cli::filter::SourceFilter {
        only,
        ..Default::default()
    };
    let filter = if targets.is_empty() { filter } else { &named };
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    // No scan: someone who typed `update` has decided, and checking first
    // means waiting on `checkupdates`, the helper and `flatpak remote-ls` —
    // three network round trips — to produce a list the tools recompute a
    // second later anyway (user decision 2026-09-17). Detection is PATH
    // probes only.
    let mut scan = scanner::detect_sources(&runner, config);
    let known: Vec<&str> = scan.sources.iter().map(|s| s.id.as_str()).collect();
    filter.check(&known)?;
    if filter.allows(&SourceId::npm()) {
        scanner::check_npm(&mut scan, &runner);
        // Only to someone who asked for npm: it is why nothing runs.
        if !filter.only.is_empty()
            && let Some(note) = scan.npm_note()
        {
            eprintln!("{note}");
        }
    }
    if let Some(apps) = picks.get(&SourceId::flatpak()) {
        locate_apps(&mut scan, &runner, apps)?;
    }
    let tool = executor::sudo::detect(config);
    let plan = planner::plan_full_upgrade(&scan, |id| filter.allows(id));
    let plan = planner::only_packages(plan, &scan, &picks)?;
    let mut plan = planner::with_hooks(plan, &config.update, tool);
    if restarts {
        plan = planner::with_restarts(plan, tool, &config.file_args());
    }

    // Typing `update` is the decision: no plan and no [Y/n] of paclens's
    // own. pacman and the helper show what they will change and ask for
    // themselves (design §13, 2026-10-06). `--dry-run` still shows it all.
    // Checked live, before anything asks for a password: pacman would only
    // say "unable to lock database" after the sudo prompt (#5).
    let lock = scanner::probe_db_lock();
    let blocked = lock.blocks(&plan).then(|| lock.explain(tool)).flatten();
    if format == OutputFormat::Json {
        let mut words = vec!["update".to_string()];
        words.extend(targets.iter().cloned());
        for (flag, ids) in [("--only", &filter.only), ("--disable", &filter.disable)] {
            if targets.is_empty() && !ids.is_empty() {
                words.extend([flag.to_string(), ids.join(",")]);
            }
        }
        words.extend(parallel.then(|| "--parallel".into()));
        words.extend(auto_asked.then(|| "--auto".into()));
        let payload = Payload {
            hand_over: (!plan.is_empty()).then(|| caller.hand_over(&words, config)),
            update: executor::record::ids(&plan),
            run: Preview::of(
                &plan,
                tool,
                (parallel, !raw, !restarts && !raw),
                blocked.as_deref(),
                config,
            ),
        };
        print!("{}", output::json("update", &payload)?);
        return Ok(());
    }
    if dry_run || plan.is_empty() {
        // The block first: the list below is what runs once it clears.
        if let Some(why) = &blocked {
            println!("{}", styles.error(&format!("nothing would run: {why}")));
            println!("{}", styles.dim("once the lock clears:"));
        }
        print!("{}", render_plan(&plan, tool, parallel, dry_run, styles));
        return Ok(());
    }
    if let Some(why) = blocked {
        anyhow::bail!("nothing ran: {why}");
    }
    if raw {
        let mut log = UpdateLog::open_default()?;
        log.asked = asked;
        let report = executor::execute(&plan, &executor::InteractiveRunner, &mut log, tool);
        return outcome(&report, &config.update);
    }
    if auto.is_some() {
        if !config.update.auto_answer && !accept_full_auto(&plan, tool)? {
            println!("nothing ran");
            return Ok(());
        }
        full_auto::hold_interrupt();
    }
    let before = scanner::Before::now();
    let report = execute_flow(config, &plan, parallel, auto, asked, styles)?;
    // Whatever else failed: what pacman changed is changed.
    let after = super::restart::after_update(config, &before, !restarts, styles);
    outcome(&report, &config.update).and(after)
}

/// `update --dry-run` for a program: install's shape. Nothing is looked up, so
/// it names sources and no versions.
#[derive(serde::Serialize)]
struct Payload<'a> {
    /// Give this to the person at the terminal.
    hand_over: Option<String>,
    update: Vec<String>,
    #[serde(flatten)]
    run: Preview<'a>,
}

/// Where the named apps are installed, so only those installations are
/// touched. Local, so it costs no network.
fn locate_apps(
    scan: &mut ScanResult,
    runner: &SystemCommandRunner,
    apps: &[String],
) -> anyhow::Result<()> {
    let installed = crate::providers::flatpak::FlatpakProvider::new(runner).scan_installed()?;
    for app in apps {
        anyhow::ensure!(
            installed.iter().any(|p| &p.name == app),
            Kind::NotFound.stop(format!(
                "no installed Flatpak has the id {app:?} — `flatpak list` shows them"
            ))
        );
    }
    scan.packages
        .extend(installed.into_iter().filter(|p| apps.contains(&p.name)));
    for source in &mut scan.sources {
        if source.id == SourceId::flatpak() {
            source.last_scanned = Some(scan.scanned_at);
        }
    }
    Ok(())
}

/// `paclens rebuild`: build installed AUR packages again (#35).
pub fn rebuild(config: &Config, names: &[String], stdin_is_tty: bool) -> anyhow::Result<()> {
    anyhow::ensure!(
        stdin_is_tty,
        Kind::NeedsPerson.stop("rebuild needs a terminal for the helper's prompts")
    );
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let foreign = crate::providers::aur::foreign_names(&runner)?;
    if let Some(name) = names.iter().find(|n| !foreign.contains(*n)) {
        return Err(Kind::NotFound.stop(format!(
            "{name:?} is not an installed AUR package — `pacman -Qm` lists them"
        )));
    }
    let helper = crate::providers::aur::detect(&config.general.aur_helper)
        .helper()
        .ok_or_else(|| anyhow::anyhow!("no AUR helper found (paru, yay or pikaur)"))?;
    let plan = planner::plan_rebuild(helper, names);
    let tool = executor::sudo::detect(config);
    let lock = scanner::probe_db_lock();
    if let Some(why) = lock.blocks(&plan).then(|| lock.explain(tool)).flatten() {
        anyhow::bail!("nothing ran: {why}");
    }
    let mut log = UpdateLog::open_default()?;
    let report = executor::execute(&plan, &executor::InteractiveRunner, &mut log, tool);
    outcome(&report, &config.update.for_removal())
}

/// Update what needs no password and asks nothing, for the timer (#88).
/// `None` when nothing of that kind is pending.
pub fn unattended(
    config: &Config,
    scan: &ScanResult,
    filter: &crate::cli::filter::SourceFilter,
) -> anyhow::Result<Option<ExecutionReport>> {
    let tool = executor::sudo::detect(config);
    let mut plan = unattended_plan(scan, filter, tool);
    plan.steps.retain(|s| !s.targets.is_empty());
    if plan.is_empty() {
        return Ok(None);
    }
    // Your own commands around an update stay around this one: a snapshot
    // that cannot be taken here stops it.
    let plan = planner::with_hooks(plan, &config.update, tool);
    let mut log = UpdateLog::open_default()?;
    Ok(Some(executor::execute(
        &plan,
        &executor::InteractiveRunner,
        &mut log,
        tool,
    )))
}

/// The steps that can run with nobody there: the same test `--parallel` uses.
pub fn unattended_plan(
    scan: &ScanResult,
    filter: &crate::cli::filter::SourceFilter,
    tool: Option<&str>,
) -> ActionPlan {
    let mut plan = planner::plan_full_upgrade(scan, |id| filter.allows(id));
    plan.steps
        .retain(|step| executor::runs_in_background(step, tool));
    plan
}

/// The warning, and the yes it needs (design §4); `auto_answer` in the config
/// is that yes given once for all.
fn accept_full_auto(plan: &ActionPlan, tool: Option<&str>) -> anyhow::Result<bool> {
    let (cols, _) = crossterm::terminal::size().unwrap_or((80, 24));
    let paru = plan
        .steps
        .iter()
        .any(|s| s.command.first().is_some_and(|c| c == "paru"));
    for line in full_auto::warning(paru, executor::sudo::worth_priming(plan, tool)) {
        // Whole words, whatever the width.
        match line {
            "" => println!(),
            line => wrap_words(line, usize::from(cols))
                .iter()
                .for_each(|row| println!("{row}")),
        }
    }
    println!("To skip this question: auto_answer = true under [update].\n");
    print!("Turn on full auto for this run? [y/N] ");
    std::io::stdout().flush()?;
    Ok(super::migrate::accepts(&super::migrate::read_answer()?))
}

/// The execute half of a bare `paclens update`: one sudo prompt, run, report.
fn execute_flow(
    config: &Config,
    plan: &ActionPlan,
    parallel: bool,
    auto: Option<PathBuf>,
    asked: Asked,
    styles: &Styles,
) -> anyhow::Result<ExecutionReport> {
    let mut update = config.update.clone();
    // A second password prompt would strand a hands-free run.
    update.sudo_loop |= auto.is_some();
    let sudo_loop = update.loop_interval();
    let tool = executor::sudo::detect(config);

    // A warm timestamp only once there is one to keep warm (#24).
    let primed = prime_privilege(plan, tool);
    if executor::sudo::worth_priming(plan, tool) && !primed {
        return Err(Kind::NeedsPerson.stop("not authenticated — nothing ran"));
    }
    let _keepalive = (primed && sudo_loop.is_some())
        .then(|| sudo_loop.map(executor::sudo::Keepalive::start))
        .flatten();

    // The pacman step runs under the live view, on its own pty; every other
    // step keeps the terminal as before (#82).
    let runner = ViewRunner {
        opts: crate::update_view::live::ViewOptions {
            auto,
            ..crate::cli::pacman::view_options(config, styles, primed)
        },
    };
    let mut log = UpdateLog::open_default()?;
    log.asked = asked;
    let report = if parallel {
        executor::execute_concurrent(plan, &runner, &mut log, tool)
    } else {
        executor::execute(plan, &runner, &mut log, tool)
    };
    if let Some(line) = executor::ignored_line(&report, |id| config.update.ignores(id)) {
        log.line(&line);
    }

    println!();
    print!("{}", render_report(&report, &config.update, styles));
    Ok(report)
}

/// The run's exit: an ignored source's failure is in the report, never in the
/// exit code (#23).
pub(super) fn outcome(
    report: &ExecutionReport,
    update: &crate::config::schema::Update,
) -> anyhow::Result<()> {
    let mut errors = Vec::new();
    let failed = report
        .steps
        .iter()
        .filter(|s| matches!(s.status, StepStatus::Failed { .. }) && !update.ignores(&s.source_id))
        .count();
    if failed > 0 {
        errors.push(format!(
            "{failed} of {} sources failed — see the log above",
            report.executed()
        ));
    }
    for step in &report.steps {
        if step.status.missing_privilege_tool() {
            errors.push(format!(
                "{} could not run: {}",
                step.label,
                executor::NO_PRIVILEGE_TOOL
            ));
        }
    }
    if !errors.is_empty() {
        anyhow::bail!("{}", errors.join("; "));
    }
    Ok(())
}

/// Authenticate once, here, where the reader is looking.
///
/// Without this, `pacman -Syu` asks for a password and then paru — which
/// self-elevates, and is never run under sudo — asks again seconds later.
/// One `sudo -v` up front satisfies both, because they share the terminal's
/// sudo timestamp (user decision 2026-09-21).
///
/// A cancelled or failed prompt stops the run: nothing has been changed yet,
/// and carrying on would only ask again at every privileged step.
/// `sudo_loop` keeps it answered for as long as the run takes.
pub(super) fn prime_privilege(plan: &ActionPlan, tool: Option<&str>) -> bool {
    if !executor::sudo::worth_priming(plan, tool) {
        return false;
    }

    let argv = executor::sudo::prime_command();
    std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .status()
        .map(|st| st.success())
        .unwrap_or(false)
}

/// The plan, once: each step's label and the exact command that will run,
/// privilege prefix included, so the preview and the run cannot disagree
/// (P1). No package list, because none was looked up (2026-09-17). Under
/// `--parallel` a step that runs beside the others ends in `&`.
fn render_plan(
    plan: &ActionPlan,
    tool: Option<&str>,
    parallel: bool,
    dry_run: bool,
    s: &Styles,
) -> String {
    let n = executor::executable_steps(plan, tool);
    let summary = if plan.is_empty() {
        s.summary_ok("no source can be updated")
    } else {
        let commands = crate::format::count(n, "command");
        s.summary_updates(&if dry_run {
            format!("would run {commands}")
        } else {
            format!("update {} {commands}", s.bullet())
        })
    };

    let mut out = format!("{}\n", summary);
    let label_w = plan
        .steps
        .iter()
        .map(|step| step.label.len())
        .max()
        .unwrap_or(0);
    if let Some(command) = preview::authenticate(plan, tool).filter(|_| dry_run) {
        let command = crate::format::display_command(&command);
        out.push_str(&format!("  {}\n", s.dim(&format!("{command} first"))));
    }
    for step in &plan.steps {
        let label = s.title(&format!("{:label_w$}", step.label));
        let line = match executor::skip_reason(step, tool) {
            Some(reason) => s.dim(&format!("skipped — {reason}")),
            None => {
                let mut cmd =
                    crate::format::display_command(&executor::effective_command(step, tool));
                if parallel && executor::runs_in_background(step, tool) {
                    cmd.push_str(" &");
                }
                if dry_run && preview::tool_asks(step) {
                    cmd.push_str(&format!("  {}", s.dim("asks")));
                }
                cmd
            }
        };
        out.push_str(&format!("  {label}  {line}\n"));
    }
    out
}

/// Render the post-execution report: a headline, one line per step
/// (✓ succeeded / ✗ failed / · skipped), and the log path. Pure for the same
/// reason as `render_plan`.
fn render_report(
    report: &ExecutionReport,
    update: &crate::config::schema::Update,
    s: &Styles,
) -> String {
    let log = s.dim(&format!("log {}", report.log_path.display()));
    if report.failed() == 0 && report.skipped() == 0 && report.executed() > 0 {
        return format!(
            "{} {} {} {}\n",
            s.success(s.check()),
            s.summary_ok(&format!("{} done", report.executed())),
            s.dim(s.bullet()),
            log
        );
    }
    let executed = report.executed();
    let counts = format!(
        "{} ran {b} {} succeeded",
        crate::format::count(executed, "source"),
        report.succeeded(),
        b = s.bullet()
    );
    let fatal = report.fatal(|id| update.ignores(id));
    let ignored = report
        .steps
        .iter()
        .filter(|s| matches!(s.status, StepStatus::Failed { .. }) && update.ignores(&s.source_id))
        .count();
    let mut text = counts;
    if report.failed() > 0 {
        text.push_str(&format!(" {b} {} failed", report.failed(), b = s.bullet()));
        if ignored > 0 {
            text.push_str(&format!(" ({ignored} ignored)"));
        }
    }
    let headline = if fatal > 0 {
        s.error(&text)
    } else {
        s.summary_ok(&text)
    };

    let mut out = String::new();
    out.push_str(&format!("{}\n", headline));

    let name_w = report
        .steps
        .iter()
        .map(|st| st.label.as_str().len())
        .max()
        .unwrap_or(0);
    for st in &report.steps {
        let name = format!("{:name_w$}", st.label.as_str());
        let line = match &st.status {
            // No targets means nothing was counted, not that nothing moved:
            // an unchecked run has no list to count. Say "done" rather than
            // report zero packages (P1).
            StepStatus::Succeeded if st.targets == 0 => {
                format!("  {} {}  done", s.success(s.check()), s.title(&name),)
            }
            StepStatus::Succeeded => format!(
                "  {} {}  {} updated",
                s.success(s.check()),
                s.title(&name),
                executor::target_noun(&st.source_id, st.targets),
            ),
            StepStatus::Failed { detail } => {
                let mut line = format!(
                    "  {} {}  {}",
                    s.error(s.cross()),
                    s.title(&name),
                    s.error(&format!("failed ({detail})")),
                );
                if update.ignores(&st.source_id) {
                    line.push_str(&format!(" {}", s.dim(&format!("{} ignored", s.bullet()))));
                }
                line
            }
            StepStatus::Skipped { reason } => format!(
                "  {} {}",
                s.bullet(),
                s.dim(&format!("{name}  skipped — {reason}"))
            ),
        };
        out.push_str(&line);
        out.push('\n');
    }

    out.push_str(&format!(
        "\n  {}\n",
        s.dim(&format!("log: {}", report.log_path.display()))
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ColorTheme;
    use crate::model::{
        CacheSizes, PendingUpdate, SCHEMA_VERSION, ScanResult, Source, SourceId, SourceKind,
    };
    use chrono::Utc;

    /// A plan step, spelled out: `(interactive, privileged)` is the pair the
    /// preview turns into a promise about when it runs.
    fn plan_step(label: &str, interactive: bool, privileged: bool) -> crate::model::ActionStep {
        crate::model::ActionStep {
            label: label.to_string(),
            source_id: SourceId::pacman(),
            kind: crate::model::ActionKind::Update,
            targets: Vec::new(),
            command: vec![label.to_string()],
            privileged,
            interactive,
            pacman_db: false,
            after: None,
        }
    }

    /// The preview promises when a step runs, not just what it runs (P1), and
    /// it promises it by asking the executor — not by repeating the rule.
    #[test]
    fn the_parallel_preview_marks_the_steps_that_run_at_once() {
        let plan = ActionPlan {
            steps: vec![
                plan_step("pacman", true, true),
                plan_step("flatpak · system", false, true),
                plan_step("cargo", false, false),
            ],
        };
        let text = render_plan(&plan, Some("sudo"), true, true, &plain());
        let line = |label: &str| {
            text.lines()
                .find(|l| l.trim_start().starts_with(label))
                .unwrap_or_default()
                .to_string()
        };
        assert!(line("cargo").ends_with('&'), "{text}");
        assert!(
            !line("pacman").ends_with('&'),
            "a step that asks questions keeps the terminal:\n{text}"
        );
        assert!(
            !line("flatpak").ends_with('&'),
            "design §11 — nothing privileged runs in the background:\n{text}"
        );
        let serial = render_plan(&plan, Some("sudo"), false, true, &plain());
        assert!(!serial.contains('&'), "{serial}");
    }

    /// Piped styler: Unicode glyphs, no ANSI — deterministic for assertions.
    fn plain() -> Styles {
        Styles::resolve(false, ColorTheme::Dark, false)
    }

    fn ascii() -> Styles {
        Styles::resolve(true, ColorTheme::Dark, true)
    }

    fn scan(updates: Vec<PendingUpdate>) -> ScanResult {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: vec![
                Source {
                    id: SourceId::pacman(),
                    kind: SourceKind::Pacman,
                    available: true,
                    last_scanned: None,
                    accurate_updates: true,
                    scan_error: None,
                },
                Source {
                    id: SourceId::flatpak(),
                    kind: SourceKind::Flatpak,
                    available: true,
                    last_scanned: None,
                    accurate_updates: true,
                    scan_error: None,
                },
            ],
            packages: Vec::new(),
            updates,
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: CacheSizes::default(),
            flatpak_profile_sizes: Default::default(),
            profile_dir_sizes: Default::default(),
            aur_helper: crate::providers::aur::HelperChoice::Detected(
                crate::providers::aur::AurHelper::Paru,
            ),
            kernel: None,
            pacfiles: Vec::new(),
            stale_processes: Vec::new(),
            repo_arch: Default::default(),
            news: Vec::new(),
            mirror: None,
            overlap_failures: Default::default(),
            build_deps: Default::default(),
            check_ms: Default::default(),
            shadows: Vec::new(),
        }
    }

    #[test]
    fn disable_drops_a_source_from_the_plan_and_only_keeps_one() {
        let s = scan(Vec::new());
        let sources = |f: &crate::cli::filter::SourceFilter| -> Vec<SourceId> {
            planner::plan_full_upgrade(&s, |id| f.allows(id))
                .steps
                .into_iter()
                .map(|st| st.source_id)
                .collect()
        };
        let all = sources(&Default::default());
        assert!(all.contains(&SourceId::pacman()) && all.contains(&SourceId::flatpak()));
        let off = crate::cli::filter::SourceFilter {
            disable: vec!["pacman".to_string()],
            ..Default::default()
        };
        assert!(!sources(&off).is_empty());
        assert!(sources(&off).iter().all(|id| *id == SourceId::flatpak()));
        let only = crate::cli::filter::SourceFilter {
            only: vec!["pacman".to_string()],
            ..Default::default()
        };
        assert!(!sources(&only).is_empty());
        assert!(sources(&only).iter().all(|id| *id == SourceId::pacman()));
    }

    #[test]
    fn an_unchecked_plan_still_has_something_to_execute() {
        // The bug this pins: the confirm gate counted *packages*, and an
        // unchecked plan carries none, so `update` printed "nothing to
        // execute" and ran nothing. Count sources (2026-09-17).
        let s = scan(Vec::new());
        let plan = planner::plan_full_upgrade(&s, |_| true);

        assert!(plan.steps.iter().all(|step| step.targets.is_empty()));
        assert!(
            executor::executable_steps(&plan, Some("sudo")) > 0,
            "an unchecked plan must still be executable"
        );
    }

    #[test]
    fn the_plan_names_each_source_and_the_exact_command_it_will_run() {
        // No package list: nothing was looked up. P1 asks for the commands,
        // and these are them (2026-09-17).
        let s = scan(Vec::new());
        let plan = planner::plan_full_upgrade(&s, |_| true);
        let text = render_plan(&plan, Some("sudo"), false, false, &plain());

        assert!(text.starts_with("update · 3 commands"), "{text}");
        // The privilege prefix is in the command itself, so the preview and
        // the run cannot disagree — and each command appears once.
        assert!(text.contains("sudo pacman -Syu"), "{text}");
        assert_eq!(text.matches("pacman -Syu").count(), 1, "{text}");
        assert!(text.contains("flatpak update --user"), "{text}");
        assert!(text.contains("sudo flatpak update --system"), "{text}");
        assert!(!text.contains('\u{1b}'), "no ANSI in the plain styler");
    }

    #[test]
    fn a_source_with_nothing_pending_still_gets_its_command() {
        // The whole point: paclens did not check, so it cannot skip a source
        // for having nothing to do. The tool says that itself, faster.
        let s = scan(Vec::new());
        let plan = planner::plan_full_upgrade(&s, |_| true);
        assert!(!plan.is_empty(), "the unchecked plan runs anyway");
    }

    #[test]
    fn both_flatpak_installations_are_in_an_unchecked_plan() {
        // Which installation holds an out-of-date app is exactly what was not
        // looked up, so both get a command — and the system one asks for
        // root, which the plan shows before the prompt.
        let s = scan(Vec::new());
        let plan = planner::plan_full_upgrade(&s, |id| id == &SourceId::flatpak());
        assert_eq!(plan.steps.len(), 2, "one per installation");
        assert!(plan.requires_sudo(), "the system half needs it");
        let text = render_plan(&plan, Some("sudo"), false, false, &plain());
        assert!(text.contains("flatpak · user"), "{text}");
        assert!(text.contains("flatpak · system"), "{text}");
    }

    #[test]
    fn a_machine_with_no_usable_source_says_so() {
        let mut s = scan(Vec::new());
        for source in s.sources.iter_mut() {
            source.available = false;
        }
        let plan = planner::plan_full_upgrade(&s, |_| true);
        let text = render_plan(&plan, Some("sudo"), false, false, &plain());
        assert!(text.contains("no source can be updated"), "{text}");
        assert!(!text.contains("sudo"), "{text}");
    }

    #[test]
    fn an_aur_only_plan_is_still_worth_priming() {
        // paru is never run under sudo — it escalates itself — so the plan
        // carries no privileged step and would still stop for a password.
        let mut s = scan(Vec::new());
        s.sources.push(Source {
            id: SourceId::aur(),
            kind: SourceKind::Aur,
            available: true,
            last_scanned: None,
            accurate_updates: true,
            scan_error: None,
        });
        let plan = planner::plan_full_upgrade(&s, |id| id.as_str() == "aur");

        let text = render_plan(&plan, Some("sudo"), false, true, &plain());
        assert!(text.contains("paru -Syu"), "{text}");
        assert!(
            !plan.requires_sudo(),
            "nothing in an AUR plan runs under sudo"
        );
        assert!(executor::sudo::worth_priming(&plan, Some("sudo")));
        assert!(
            !executor::sudo::worth_priming(&plan, Some("doas")),
            "sudo -v is sudo's own"
        );
        assert!(!executor::sudo::worth_priming(&plan, None));
    }

    #[test]
    fn a_plan_that_never_escalates_is_not_worth_priming() {
        let s = scan(Vec::new());
        let plan = planner::plan_full_upgrade(&s, |id| id.as_str() == "cargo");
        assert!(!executor::sudo::worth_priming(&plan, Some("sudo")));
    }

    // --- the post-execution report ---
    use crate::executor::StepReport;
    use std::path::PathBuf;

    fn report(steps: Vec<StepReport>) -> ExecutionReport {
        ExecutionReport {
            steps,
            log_path: PathBuf::from("/tmp/paclens/2026-06-12.log"),
        }
    }

    fn step(source: SourceId, targets: usize, status: StepStatus) -> StepReport {
        labelled_step(source.to_string(), source, targets, status)
    }

    /// A step whose display name is not just its source id — flatpak's two
    /// installations are two steps of one source.
    fn labelled_step(
        label: String,
        source: SourceId,
        targets: usize,
        status: StepStatus,
    ) -> StepReport {
        StepReport {
            label,
            source_id: source,
            targets,
            status,
        }
    }

    #[test]
    fn report_lists_success_failure_and_skip_with_the_log_path() {
        let r = report(vec![
            step(
                SourceId::pacman(),
                3,
                StepStatus::Skipped {
                    reason: "execution arrives in v0.1".to_string(),
                },
            ),
            labelled_step(
                "flatpak · user".to_string(),
                SourceId::flatpak(),
                2,
                StepStatus::Succeeded,
            ),
            labelled_step(
                "flatpak · system".to_string(),
                SourceId::flatpak(),
                1,
                StepStatus::Failed {
                    detail: "exit 1".to_string(),
                },
            ),
        ]);
        let text = render_report(&r, &Default::default(), &plain());

        assert!(
            text.contains("2 sources ran · 1 succeeded · 1 failed"),
            "headline missing:\n{text}"
        );
        // One source, two installations: the rows must be told apart, or a
        // green flatpak and a red flatpak say nothing about which half failed.
        let row = |needle: &str| {
            text.lines()
                .find(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("no {needle} row in:\n{text}"))
                .to_string()
        };
        let ok = row("flatpak · user");
        assert!(
            ok.contains('✓') && ok.contains("2 flatpaks updated"),
            "{ok}"
        );
        let failed = row("flatpak · system");
        assert!(
            failed.contains('✗') && failed.contains("failed (exit 1)"),
            "{failed}"
        );
        let skipped = row("pacman");
        assert!(
            skipped.contains("skipped — execution arrives in v0.1"),
            "{skipped}"
        );
        assert!(
            text.contains("log: /tmp/paclens/2026-06-12.log"),
            "log path missing:\n{text}"
        );
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn only_a_fatal_failure_fails_the_run() {
        let failed = || StepStatus::Failed {
            detail: "exit 1".to_string(),
        };
        let update = crate::config::schema::Update {
            ignore_failures: vec!["flatpak".to_string()],
            ..Default::default()
        };
        let ignored_only = report(vec![step(SourceId::flatpak(), 0, failed())]);
        assert!(outcome(&ignored_only, &update).is_ok());
        assert!(outcome(&ignored_only, &Default::default()).is_err());
        let mixed = report(vec![
            step(SourceId::flatpak(), 0, failed()),
            step(SourceId::aur(), 0, failed()),
        ]);
        let err = outcome(&mixed, &update).expect_err("aur is not ignored");
        assert_eq!(err.to_string(), "1 of 2 sources failed — see the log above");
    }

    #[test]
    fn an_ignored_failure_is_marked_and_pacman_never_is() {
        let failed = || StepStatus::Failed {
            detail: "exit 1".to_string(),
        };
        let r = report(vec![
            step(SourceId::pacman(), 0, failed()),
            step(SourceId::flatpak(), 0, failed()),
        ]);
        let update = crate::config::schema::Update {
            ignore_failures: vec!["pacman".to_string(), "flatpak".to_string()],
            ..Default::default()
        };
        let text = render_report(&r, &update, &plain());
        assert!(text.contains("2 failed (1 ignored)"), "{text}");
        let row = |id: &str| {
            text.lines()
                .find(|l| l.contains(id))
                .unwrap_or_default()
                .to_string()
        };
        assert!(
            row("flatpak").contains("failed (exit 1) · ignored"),
            "{text}"
        );
        assert!(!row("pacman").contains("ignored"), "{text}");
        // Nothing ignored: no mark anywhere.
        let plain_text = render_report(&r, &Default::default(), &plain());
        assert!(!plain_text.contains("ignored"), "{plain_text}");
    }

    #[test]
    fn a_no_tool_skip_names_the_step_in_the_error() {
        let skipped = step(
            SourceId::pacman(),
            0,
            StepStatus::Skipped {
                reason: executor::NO_PRIVILEGE_TOOL.to_string(),
            },
        );
        let mut r = report(vec![skipped]);
        let err = outcome(&r, &Default::default()).unwrap_err().to_string();
        assert_eq!(
            err,
            "pacman could not run: no privilege tool found (sudo/doas/pkexec)"
        );
        r.steps.push(step(
            SourceId::aur(),
            0,
            StepStatus::Skipped {
                reason: executor::DB_NOT_FINISHED.to_string(),
            },
        ));
        assert_eq!(
            outcome(&r, &Default::default()).unwrap_err().to_string(),
            err
        );
        r.steps.push(step(
            SourceId::cargo(),
            0,
            StepStatus::Failed {
                detail: "exit 1".to_string(),
            },
        ));
        assert_eq!(
            outcome(&r, &Default::default()).unwrap_err().to_string(),
            format!("1 of 1 sources failed — see the log above; {err}")
        );
    }

    #[test]
    fn report_headline_is_red_only_for_fatal_outcomes() {
        let s = Styles::resolve(false, ColorTheme::Dark, true);
        let update = crate::config::schema::Update {
            ignore_failures: vec!["flatpak".to_string()],
            ..Default::default()
        };
        for (status, red) in [
            (
                StepStatus::Skipped {
                    reason: executor::NO_PRIVILEGE_TOOL.to_string(),
                },
                true,
            ),
            (
                StepStatus::Skipped {
                    reason: executor::DB_NOT_FINISHED.to_string(),
                },
                false,
            ),
            (
                StepStatus::Skipped {
                    reason: "cancelled".to_string(),
                },
                false,
            ),
            (
                StepStatus::Failed {
                    detail: "exit 1".to_string(),
                },
                false,
            ),
        ] {
            let r = report(vec![step(SourceId::flatpak(), 0, status)]);
            let plain_text = render_report(&r, &update, &plain());
            let headline = plain_text.lines().next().unwrap();
            let expected = if red {
                s.error(headline)
            } else {
                s.summary_ok(headline)
            };
            assert_eq!(
                render_report(&r, &update, &s).lines().next(),
                Some(expected.as_str())
            );
            assert_eq!(outcome(&r, &update).is_err(), red);
        }
    }

    #[test]
    fn a_no_tool_skip_and_ignored_failure_keep_separate_counts() {
        let r = report(vec![
            step(
                SourceId::pacman(),
                0,
                StepStatus::Skipped {
                    reason: executor::NO_PRIVILEGE_TOOL.to_string(),
                },
            ),
            step(
                SourceId::flatpak(),
                0,
                StepStatus::Failed {
                    detail: "exit 1".to_string(),
                },
            ),
        ]);
        let update = crate::config::schema::Update {
            ignore_failures: vec!["flatpak".to_string()],
            ..Default::default()
        };
        assert!(render_report(&r, &update, &plain()).contains("1 failed (1 ignored)"));
        assert_eq!(
            outcome(&r, &update).unwrap_err().to_string(),
            "pacman could not run: no privilege tool found (sudo/doas/pkexec)"
        );
    }

    #[test]
    fn an_all_green_report_is_one_line() {
        let r = report(vec![step(SourceId::flatpak(), 1, StepStatus::Succeeded)]);
        let text = render_report(&r, &Default::default(), &plain());
        // Everything worked: one line, and the log for the detail.
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("1 done"), "{text}");
        assert!(text.contains("log /tmp/paclens/2026-06-12.log"), "{text}");
        assert!(!text.contains("failed"), "{text}");
    }

    #[test]
    fn ascii_report_uses_the_ascii_marks() {
        let r = report(vec![
            step(SourceId::flatpak(), 2, StepStatus::Succeeded),
            step(
                SourceId::flatpak(),
                1,
                StepStatus::Failed {
                    detail: "exit 1".to_string(),
                },
            ),
        ]);
        let text = render_report(&r, &Default::default(), &ascii());
        assert!(text.contains("x flatpak"), "{text}");
        assert!(text.contains("! flatpak"), "{text}");
        assert!(!text.contains('✓'));
        assert!(!text.contains('✗'));
    }
}
