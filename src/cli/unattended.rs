//! `paclens update --unattended`: any question but the routine one, a password or a long silence
//! ends the step.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use serde::Serialize;

use super::filter::SourceFilter;
use super::output::{self, Kind, OutputFormat};
use super::preview::{Caller, Preview};
use crate::cli::style::Styles;
use crate::config::Config;
use crate::executor::record::{Asked, Change, Record};
use crate::executor::{self, ExecutionReport, StepRunner, StepStatus, UpdateLog, full_auto, pty};
use crate::format::one_line;
use crate::model::{ActionKind, ActionPlan, PendingUpdate, ScanResult, SourceId};
use crate::providers::SystemCommandRunner;
use crate::update_view::live::{LogTail, Transcript};
use crate::update_view::log_line::{LogEvent, classify_log};
use crate::update_view::screen::Settler;
use crate::update_view::screen_line::may_be_question;
use crate::{planner, scanner};

const TICK: Duration = Duration::from_millis(50);
/// For a stopped tool to clean up. pacman gets as long as it needs.
const GRACE: Duration = Duration::from_secs(20);
/// For sudo and a SUDO_ASKPASS program, before anything has started.
const LOGIN: Duration = Duration::from_secs(60);

const NOT_STARTED: &str = "stopped from outside before it began";

const OFF: &str = "unattended updates are off. `unattended = true` under [update] turns them on: \
                   nobody then looks at what gets installed";

pub struct Options<'a> {
    pub filter: &'a SourceFilter,
    pub targets: &'a [String],
    pub dry_run: bool,
    pub caller: Caller,
    pub format: OutputFormat,
}

pub fn run(config: &Config, options: &Options, s: &Styles) -> anyhow::Result<()> {
    let asked = Asked {
        unattended: true,
        ..options.caller.asked()
    };
    let askpass = take_askpass();
    if let Some(who) = asked.who() {
        let line = format!("{} {}", s.warn("!"), s.title(&who));
        say(options.format == OutputFormat::Json, &line);
    }
    if options.dry_run {
        return preview(config, options, askpass.is_some(), s);
    }
    let mut log = UpdateLog::open_default()?;
    log.asked = asked;
    let done = update(config, options, askpass, &mut log);
    let report = match done {
        Ok(report) => report,
        Err(why) => {
            let asked = log.asked.clone();
            log.record = Some(Record::refused(log.started, asked, &format!("{why:#}")));
            return Err(why);
        }
    };
    drop(log);
    let text = match options.format {
        OutputFormat::Json => output::json("update", &report)?,
        OutputFormat::Text => report.text(s),
    };
    let _ = io::stdout().write_all(text.as_bytes());
    match report.result {
        "needs_person" => Err(Kind::NeedsPerson.said()),
        "failed" => Err(Kind::Failed.said()),
        _ => Ok(()),
    }
}

/// Only our own sudo is told of a way in: not the scans, hooks and tools.
fn take_askpass() -> Option<OsString> {
    let program = std::env::var_os("SUDO_ASKPASS");
    // SAFETY: nothing else runs yet but the log writer, which reads no
    // variables.
    unsafe { std::env::remove_var("SUDO_ASKPASS") };
    program.filter(|p| !p.is_empty())
}

fn say(json: bool, line: &str) {
    // stdout is for the one JSON object. A reader that went away is no reason to stop.
    let _ = match json {
        true => writeln!(io::stderr(), "{line}"),
        false => writeln!(io::stdout(), "{line}"),
    };
}

struct Ready {
    scan: ScanResult,
    plan: ActionPlan,
    tool: Option<&'static str>,
}

/// Looks everything up first: `update` leaves that to the tools and their
/// questions, and here nobody reads those.
fn prepare(config: &Config, options: &Options) -> anyhow::Result<Ready> {
    let (only, picks) = super::filter::parse_targets(options.targets)?;
    let named = SourceFilter {
        only,
        ..Default::default()
    };
    let filter = match options.targets.is_empty() {
        true => options.filter,
        false => &named,
    };
    let aur = SourceId::aur();
    anyhow::ensure!(
        !filter.only.contains(&aur.0),
        Kind::NeedsPerson.stop("AUR updates run build scripts from strangers: a person reads them. `paclens update aur`")
    );
    let flatpak = SourceId::flatpak();
    anyhow::ensure!(
        !filter.only.contains(&flatpak.0),
        Kind::NeedsPerson.stop("a Flatpak update also removes runtimes that are out of support: a person looks at it. `paclens update flatpak`")
    );
    let system = SourceId::pacman();
    // Garuda's and Omarchy's updaters answer and change more than pacman does.
    let own_updater = scanner::distro().updater();
    anyhow::ensure!(
        own_updater.is_none() || !filter.only.contains(&system.0),
        Kind::NeedsPerson
            .stop("this system has its own updater: a person runs it. `paclens update pacman`")
    );
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let mut scan = scanner::scan_and_store(&runner, config)?;
    let known: Vec<&str> = scan.sources.iter().map(|s| s.id.as_str()).collect();
    filter.check(&known)?;
    if filter.allows(&SourceId::npm()) {
        scanner::check_npm(&mut scan, &runner);
    }
    let plan = planner::plan_full_upgrade(&scan, |id| {
        filter.allows(id)
            && *id != aur
            && *id != flatpak
            && (own_updater.is_none() || *id != system)
    });
    let mut plan = planner::only_packages(plan, &scan, &picks)?;
    plan.steps
        .retain(|step| !step.targets.is_empty() || unknown(&scan, &step.source_id));
    let tool = executor::sudo::detect(config);
    let mut plan = planner::with_hooks(plan, &config.update, tool);
    if config.update.restarts_itself(true) {
        plan = planner::with_restarts(plan, tool, &config.file_args());
    }
    Ok(Ready { scan, plan, tool })
}

/// Nothing pending is only a reason to skip where it was really looked up.
fn unknown(scan: &ScanResult, id: &SourceId) -> bool {
    let mut sources = scan.sources.iter();
    sources.any(|s| &s.id == id && (!s.accurate_updates || s.updates_unknown()))
}

fn locked(plan: &ActionPlan, tool: Option<&str>) -> Option<String> {
    use crate::analyzer::dblock::LOCK_PATH;
    let path = super::history::pacman_conf("DBPath", "/var/lib/pacman").join("db.lck");
    let lock = scanner::probe_db_lock_at(&path, "/proc".as_ref());
    let why = lock.blocks(plan).then(|| lock.explain(tool)).flatten();
    why.map(|w| w.replace(LOCK_PATH, &path.display().to_string()))
}

fn preview(config: &Config, options: &Options, askpass: bool, s: &Styles) -> anyhow::Result<()> {
    #[derive(Serialize)]
    struct Payload<'a> {
        unattended: bool,
        /// `-n`, `-A`, or null where it is not needed or no way was found.
        sudo: Option<&'static str>,
        update: Vec<String>,
        #[serde(flatten)]
        run: Preview<'a>,
    }
    let Ready { plan, tool, .. } = prepare(config, options)?;
    // No SUDO_ASKPASS program for a preview: it may put up a window.
    let alone = Alone::new(config, true);
    let hooks = alone.hooks(&plan);
    let root = alone.root(&plan, tool, None);
    let privileged = plan.steps.iter().any(|s| s.privileged);
    let way = match &root {
        Ok(_) if privileged => Some("-n"),
        Err(_) if askpass && tool == Some("sudo") => Some("-A"),
        _ => None,
    };
    let blocked = (!config.update.unattended)
        .then(|| OFF.to_string())
        .or_else(|| locked(&plan, tool))
        .or_else(|| hooks.err().map(|e| format!("{e:#}")))
        .or_else(|| match way {
            Some(_) => None,
            None => root.err().map(|e| format!("{e:#}")),
        });
    let mut run = Preview::of(
        &plan,
        tool,
        (false, false, false),
        blocked.as_deref(),
        config,
    );
    run.alone(way);
    if options.format == OutputFormat::Json {
        let payload = Payload {
            unattended: true,
            sudo: way,
            update: executor::record::ids(&plan),
            run,
        };
        print!("{}", output::json("update", &payload)?);
        return Ok(());
    }
    if let Some(why) = &blocked {
        println!("{} cannot run now: {why}", s.warn("!"));
    }
    if plan.is_empty() {
        println!("nothing to update");
    }
    match way {
        Some("-A") => println!("SUDO_ASKPASS is not tried here"),
        None if privileged => println!("not known yet: how sudo would be asked"),
        _ => {}
    }
    for command in run.commands() {
        println!("$ {}", crate::format::display_command(command));
    }
    Ok(())
}

fn update(
    config: &Config,
    options: &Options,
    askpass: Option<OsString>,
    log: &mut UpdateLog,
) -> anyhow::Result<Report> {
    anyhow::ensure!(config.update.unattended, Kind::NeedsPerson.stop(OFF));
    let since = crate::analyzer::news::last_upgrade(&crate::analyzer::history::parse(
        &scanner::pacman_log(),
    ));
    let Ready { scan, plan, tool } = prepare(config, options)?;
    if plan.is_empty() {
        let asked = log.asked.clone();
        log.record = Some(Record::refused(log.started, asked, "nothing to update"));
        return Ok(Report {
            result: "done",
            steps: Vec::new(),
            answered: Vec::new(),
            changed: Vec::new(),
            more_changed: 0,
            needs_person: left(&scan, since),
            log: log.path().to_path_buf(),
        });
    }
    if let Some(why) = locked(&plan, tool) {
        anyhow::bail!("nothing ran: {why}");
    }
    let mut alone = Alone::new(config, options.format == OutputFormat::Json);
    alone.hooks(&plan)?;
    alone.login = alone.root(&plan, tool, askpass)?;
    hold_signals();
    let ran = executor::execute(&plan, &alone, log, tool);
    for asker in alone.answered.borrow().iter() {
        log.line(&full_auto::log_line(asker));
    }
    let after = scanner::scan_and_store(
        &SystemCommandRunner::new(config.scan.provider_timeout_secs),
        config,
    );
    let mut report = Report::of(config, &plan, &ran, &alone, tool);
    if let Some(record) = &mut log.record {
        if let Ok(after) = &after {
            let known = |c: &Change| {
                let mut seen = record.changed.iter();
                seen.any(|k| k.name == c.name && k.to == c.to)
            };
            let new = diff(&scan, after, &sources_run(&plan, &ran, alone.wrote.get()));
            let new = new.into_iter().filter(|c| !known(c));
            record.add(new.collect());
        }
        report.changed = record.changed.clone();
        report.more_changed = record.more;
        if let Some(need) = report.needs_person.first() {
            record.result = format!("needs a person: {}", need.what);
        }
    }
    report
        .needs_person
        .extend(left(after.as_ref().unwrap_or(&scan), since));
    Ok(report)
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn note_stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

/// A clock that ends the run must not cut pacman off between two packages.
fn hold_signals() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores to an atomic.
        unsafe {
            libc::signal(
                signal,
                note_stop as extern "C" fn(libc::c_int) as libc::sighandler_t,
            )
        };
    }
}

/// How sudo lets us in. paclens never sees a password.
#[derive(Debug, Clone, PartialEq)]
enum Login {
    /// `sudo -n`: it does not ask.
    Quiet,
    /// `sudo -A`: it asks this program.
    Askpass(OsString),
}

#[derive(Debug, Clone, PartialEq)]
enum Stop {
    Question(String),
    Silent,
    Signal,
}

#[derive(Default)]
struct End {
    code: Option<i32>,
    stop: Option<Stop>,
    last: Vec<String>,
    still_runs: bool,
}

impl End {
    fn password(&self) -> bool {
        let refused = |l: &String| l.starts_with("sudo:") && l.contains("password");
        self.code != Some(0) && self.last.iter().any(refused)
    }
}

struct Alone {
    login: Login,
    silence: Duration,
    grace: Duration,
    /// pacman's own log: it says when the writing begins.
    log: PathBuf,
    /// Progress goes to stderr: stdout is for the one JSON object.
    json: bool,
    log_from: String,
    /// Our pacman was seen to start a transaction.
    wrote: Cell<bool>,
    ends: RefCell<Vec<End>>,
    answered: RefCell<Vec<&'static str>>,
}

struct Running {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    reader: Box<dyn Read + Send>,
    pid: u32,
    pty: Option<pty::Pty>,
}

impl Alone {
    fn new(config: &Config, json: bool) -> Self {
        Self {
            login: Login::Quiet,
            silence: Duration::from_secs(config.update.unattended_silence_secs.max(1)),
            grace: GRACE,
            log: super::history::pacman_log_path().into(),
            json,
            log_from: scanner::pacman_log_mark(),
            wrote: Cell::new(false),
            ends: RefCell::default(),
            answered: RefCell::default(),
        }
    }

    fn say(&self, line: &str) {
        say(self.json, line);
    }

    /// Does a rule let us run `command`, just so, without a password? A login
    /// sudo remembers proves nothing: it may not hold on the step's terminal.
    fn let_in(&self, command: &[String]) -> bool {
        let rule = self.sudo_lists("-n", command, &[]);
        rule.is_ok_and(|e| e.code == Some(0) && asks_nothing(&e.last))
    }

    fn sudo_lists(
        &self,
        way: &str,
        command: &[String],
        env: &[(&str, OsString)],
    ) -> anyhow::Result<End> {
        let words = ["sudo", way, "-l", "-l", "--"].map(String::from);
        self.quietly(&[&words, command].concat(), env)
    }

    /// Your own commands that call sudo need a rule too: they run with no
    /// terminal and no SUDO_ASKPASS.
    fn hooks(&self, plan: &ActionPlan) -> anyhow::Result<()> {
        for step in plan.steps.iter().filter(|s| super::preview::hook(s)) {
            let text = step.command.last().map_or("", String::as_str);
            let why = match asks_root(text) {
                AsksRoot::No => continue,
                AsksRoot::Command(command) if self.let_in(&command) => continue,
                AsksRoot::Command(_) => "it needs a rule of its own, and that is yours to write",
                AsksRoot::Unclear => {
                    "paclens can only check a plain `sudo COMMAND`, with nothing around it"
                }
            };
            return Err(Kind::NeedsPerson.stop(format!(
                "{} may want a password (`{}`): nothing ran.\n{why}",
                step.label,
                one_line(text, 200)
            )));
        }
        Ok(())
    }

    fn root(
        &self,
        plan: &ActionPlan,
        tool: Option<&str>,
        askpass: Option<OsString>,
    ) -> anyhow::Result<Login> {
        let steps = plan.steps.iter().filter(|s| s.privileged);
        let commands: Vec<&[String]> = steps.map(|s| s.command.as_slice()).collect();
        if commands.is_empty() {
            return Ok(Login::Quiet);
        }
        anyhow::ensure!(
            tool == Some("sudo"),
            Kind::NeedsPerson.stop("only sudo can let an unattended update in")
        );
        if commands.iter().all(|command| self.let_in(command)) {
            return Ok(Login::Quiet);
        }
        let Some(program) = askpass else {
            return Err(Kind::NeedsPerson.stop(format!(
                "sudo wants a password and nobody is here: nothing ran.\n{}",
                rule(&commands, Path::exists)
                    .unwrap_or_else(|| "README, \"Unattended updates\", has the ways in.".into())
            )));
        };
        let once = AskOnce::new(&program)?;
        let argv = ["sudo", "-A", "-v"].map(String::from);
        let mut end = self.quietly(&argv, &once.env())?;
        // The password is right. Does it cover each command?
        for command in &commands {
            if end.code == Some(0) {
                let once = AskOnce::new(&program)?;
                end = self.sudo_lists("-A", command, &once.env())?;
            }
        }
        if end.code == Some(0) {
            return Ok(Login::Askpass(program));
        }
        let said = end.last.last().map_or("no answer", String::as_str);
        Err(Kind::NeedsPerson.stop(format!(
            "SUDO_ASKPASS did not get sudo unlocked ({said}): nothing ran"
        )))
    }

    fn quietly(&self, argv: &[String], env: &[(&str, OsString)]) -> anyhow::Result<End> {
        self.watch(piped(argv, env)?, argv, LOGIN, false)
    }

    fn step(&self, argv: &[String], may_sudo: bool) -> anyhow::Result<Option<i32>> {
        let end = self.start(argv, may_sudo);
        let code = match &end {
            // Stopped is never a success, whatever it says itself.
            Ok(end) if end.stop.is_some() => Ok(end.code.filter(|code| *code != 0)),
            Ok(end) => Ok(end.code),
            Err(err) => Err(anyhow::anyhow!("{err:#}")),
        };
        self.ends.borrow_mut().push(end.unwrap_or_default());
        code
    }

    fn start(&self, argv: &[String], may_sudo: bool) -> anyhow::Result<End> {
        let from = (executor::LOG_FROM, self.log_from.clone().into());
        if may_sudo && argv.first().is_some_and(|p| p == "sudo") {
            let mut env = vec![from, ("LC_ALL", "C.UTF-8".into())];
            let mut argv = argv.to_vec();
            let once = match &self.login {
                Login::Quiet => None,
                Login::Askpass(program) => Some(AskOnce::new(program)?),
            };
            argv.insert(1, if once.is_some() { "-A" } else { "-n" }.into());
            env.extend(once.iter().flat_map(AskOnce::env));
            let running = on_terminal(pty::spawn_in(&argv, 50, 200, None, &env)?)?;
            self.watch(running, &argv, self.silence, true)
        } else {
            self.watch(piped(argv, &[from])?, argv, self.silence, true)
        }
    }

    fn watch(
        &self,
        mut run: Running,
        argv: &[String],
        silence: Duration,
        show: bool,
    ) -> anyhow::Result<End> {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let mut reader = std::mem::replace(&mut run.reader, Box::new(io::empty()));
        std::thread::spawn(move || {
            let mut buf = [0; 8192];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                if tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let start = Instant::now();
        let pacman = run.pty.is_some() && argv.iter().any(|a| a == "pacman");
        let mut transcript = (pacman && show)
            .then(scanner::cache::cache_dir)
            .and_then(Result::ok)
            .and_then(|dir| Transcript::create(&dir, &argv.join(" "), 200).ok());
        let mut log = LogTail::open(&self.log);
        let mut settler = Settler::new(200);
        let mut last: Vec<String> = Vec::new();
        let mut keep = |lines: Vec<String>| {
            for line in lines {
                let line = one_line(&line, 1000);
                if show {
                    self.say(&line);
                }
                if !line.is_empty() {
                    last.push(line);
                }
            }
            let old = last.len().saturating_sub(200);
            last.drain(..old);
        };
        let mut heard = Instant::now();
        // Once pacman may write, nothing cuts it off until it exits: hooks run after "transaction
        // completed".
        let (mut agreed, mut writing, mut judged) = (false, false, false);
        let mut told = false;
        let mut stop: Option<(Stop, Instant)> = None;
        let status = loop {
            while let Ok(bytes) = rx.try_recv() {
                (heard, judged) = (Instant::now(), false);
                if let Some(t) = &mut transcript {
                    t.record(start.elapsed(), &bytes);
                }
                keep(if run.pty.is_some() {
                    settler.feed(&bytes)
                } else {
                    // Without a terminal nobody turned `\n` into `\r\n`.
                    settler.feed(&crlf(&bytes))
                });
            }
            for line in log.read() {
                if pacman && matches!(classify_log(&line), Some((_, LogEvent::TxStarted))) {
                    writing = true;
                    // Without our yes it is someone else's.
                    self.wrote.set(self.wrote.get() || agreed);
                }
                if let Some(t) = &mut transcript {
                    t.log_line(&line);
                }
            }
            if let Some(status) = run.child.try_wait()? {
                break Some(status);
            }
            if let Some((_, since)) = &stop {
                // pacman's terminal stays open for as long as pacman lives:
                // closing it would hang it up.
                if !pacman && since.elapsed() > self.grace {
                    break None;
                }
                std::thread::sleep(TICK);
                continue;
            }
            let partial = settler.partial();
            let asks = run.pty.is_some() && may_be_question(&partial) && !writing;
            let hands_off = agreed || writing;
            if STOP.load(Ordering::Relaxed) && hands_off && !told {
                told = true;
                self.say("asked to stop: pacman has its yes and finishes first");
            }
            let why = if STOP.load(Ordering::Relaxed) && !hands_off {
                Some(Stop::Signal)
            } else if heard.elapsed() >= silence && !hands_off {
                Some(Stop::Silent)
            } else if asks
                && heard.elapsed() >= full_auto::NOBODY_CAME
                // It asks again after our yes and before it writes, like for a key. Only if it is
                // surely pacman that waits, and its log would show a transaction.
                && (!agreed
                    || pacmans_own(&partial)
                        && log.follows(&self.log)
                        && pty::waits_alone(run.pid, "pacman"))
            {
                let rows = settler.tail(8);
                let text = match partial.contains("[Y/n]") || partial.contains("[y/N]") {
                    true if partial.starts_with("::") => partial.clone(),
                    // "Do you want to delete it?": the row above names it.
                    true => rows[rows.len().saturating_sub(2)..].join(" "),
                    // A list to choose from: the rows above say what of.
                    false => rows.join(" "),
                };
                Some(Stop::Question(one_line(&text, 600)))
            } else {
                None
            };
            if let Some(why) = why {
                run.interrupt();
                stop = Some((why, Instant::now()));
            } else if asks && !judged && heard.elapsed() >= full_auto::QUIET {
                judged = true;
                if full_auto::routine_asker(partial.trim_end()) == Some("pacman")
                    && full_auto::may_answer(run.pid, "pacman")
                {
                    self.answered.borrow_mut().push("pacman");
                    run.type_in(full_auto::YES);
                    agreed = true;
                }
            }
            std::thread::sleep(TICK);
        };
        let has_terminal = run.pty.is_some();
        run.close(status.is_none());
        while let Ok(bytes) = rx.recv_timeout(Duration::from_millis(200)) {
            if let Some(t) = &mut transcript {
                t.record(start.elapsed(), &bytes);
            }
            keep(settler.feed(&if has_terminal { bytes } else { crlf(&bytes) }));
        }
        let rest = settler.partial();
        let code = status.as_ref().and_then(pty::exit_code);
        let mut stop = stop.map(|(why, _)| why);
        // It asked, found no input and gave up.
        if stop.is_none() && code != Some(0) && !has_terminal && may_be_question(&rest) {
            stop = Some(Stop::Question(one_line(&rest, 600)));
        }
        keep(vec![rest]);
        Ok(End {
            code,
            stop,
            last,
            still_runs: status.is_none() && has_terminal,
        })
    }
}

fn crlf(bytes: &[u8]) -> Vec<u8> {
    let line = |b: &u8| match b {
        b'\n' => vec![b'\r', b'\n'],
        b => vec![*b],
    };
    bytes.iter().flat_map(line).collect()
}

/// In a session of its own: no input, no terminal, one pipe for all it prints.
fn piped(argv: &[String], env: &[(&str, OsString)]) -> anyhow::Result<Running> {
    let (program, args) = argv.split_first().context("empty command")?;
    let (reader, writer) = io::pipe()?;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(std::process::Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    if program == "sudo" {
        cmd.env("LC_ALL", "C.UTF-8");
    }
    let leave = || {
        // SAFETY: setsid takes nothing and is safe between fork and exec.
        match unsafe { libc::setsid() } {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    };
    // SAFETY: the hook makes one system call.
    unsafe { std::os::unix::process::CommandExt::pre_exec(&mut cmd, leave) };
    let child = cmd
        .spawn()
        .with_context(|| format!("failed to launch `{program}`"))?;
    Ok(Running {
        pid: child.id(),
        child: Box::new(child),
        reader: Box::new(reader),
        pty: None,
    })
}

fn on_terminal(mut pty: pty::Pty) -> anyhow::Result<Running> {
    Ok(Running {
        reader: std::mem::replace(&mut pty.reader, Box::new(io::empty())),
        pid: pty.child.process_id().context("it has no pid")?,
        child: std::mem::replace(&mut pty.child, Box::new(Gone)),
        pty: Some(pty),
    })
}

impl Running {
    fn type_in(&mut self, bytes: &[u8]) {
        if let Some(w) = self.pty.as_mut().and_then(|p| p.writer.as_mut()) {
            let _ = w.write_all(bytes).and_then(|()| w.flush());
        }
    }

    /// ^C on its terminal, or SIGTERM to its whole group.
    fn interrupt(&mut self) {
        match self.pty.is_some() {
            true => self.type_in(b"\x03"),
            false => self.kill_group(libc::SIGTERM),
        }
    }

    fn kill_group(&self, signal: i32) {
        if let Ok(pid @ 1..) = i32::try_from(self.pid) {
            // SAFETY: kill(2) takes no pointers; the group is the session
            // `piped` made, and its leader is not reaped yet.
            unsafe { libc::kill(-pid, signal) };
        }
    }

    /// `alive`: it did not stop, and it is not pacman.
    fn close(mut self, alive: bool) {
        match self.pty.take() {
            Some(pty) => {
                // Unmuted, the closing writer would press enter.
                if let Some(fd) = pty.master_fd() {
                    pty::mute_eof(fd);
                }
                drop(pty.close());
            }
            None if alive => {
                self.kill_group(libc::SIGKILL);
                let _ = self.child.wait();
            }
            None => {}
        }
    }
}

#[derive(Debug)]
struct Gone;

impl portable_pty::ChildKiller for Gone {
    fn kill(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(Gone)
    }
}

impl portable_pty::Child for Gone {
    fn try_wait(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
        Ok(None)
    }
    fn wait(&mut self) -> io::Result<portable_pty::ExitStatus> {
        Err(io::ErrorKind::NotFound.into())
    }
    fn process_id(&self) -> Option<u32> {
        None
    }
}

impl StepRunner for Alone {
    fn run(&self, argv: &[String]) -> anyhow::Result<Option<i32>> {
        self.step(argv, true)
    }

    fn run_locked(&self, argv: &[String]) -> anyhow::Result<Option<i32>> {
        self.step(argv, false)
    }

    fn run_captured(&self, argv: &[String]) -> anyhow::Result<(Option<i32>, String)> {
        Ok((self.run_locked(argv)?, String::new()))
    }

    fn stopped(&self) -> Option<&'static str> {
        STOP.load(Ordering::Relaxed).then_some(NOT_STARTED)
    }

    fn saw_transaction(&self) -> bool {
        self.wrote.get()
    }

    fn announce(&self, header: &str) {
        self.say(header);
    }
}

/// A second try could lock the account: sudo asks a SUDO_ASKPASS program again after a wrong
/// password.
struct AskOnce {
    /// Ours alone, and gone afterwards.
    dir: PathBuf,
    program: OsString,
}

impl AskOnce {
    fn new(program: &std::ffi::OsStr) -> anyhow::Result<Self> {
        let name = scanner::cache::cache_dir()?.join("askpass-XXXXXX");
        let mut name = std::ffi::CString::new(name.as_os_str().as_bytes())?.into_bytes_with_nul();
        // SAFETY: mkdtemp fills in the X's of a string that ends in NUL.
        if unsafe { libc::mkdtemp(name.as_mut_ptr().cast()) }.is_null() {
            return Err(io::Error::last_os_error()).context("no private folder for sudo's helper");
        }
        name.pop();
        let once = Self {
            dir: OsString::from_vec(name).into(),
            program: program.to_os_string(),
        };
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(once.script())?;
        file.write_all(
            b"#!/bin/sh\n/usr/bin/rm -- \"$0\" || exit 1\nexec \"$PACLENS_ASKPASS\" \"$@\"\n",
        )?;
        Ok(once)
    }

    fn script(&self) -> PathBuf {
        self.dir.join("askpass")
    }

    fn env(&self) -> Vec<(&'static str, OsString)> {
        vec![
            ("SUDO_ASKPASS", self.script().into_os_string()),
            ("PACLENS_ASKPASS", self.program.clone()),
        ]
    }
}

impl Drop for AskOnce {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug, PartialEq)]
enum AsksRoot {
    No,
    Command(Vec<String>),
    Unclear,
}

/// What a line of shell wants root for. Only the simplest form is read; what
/// a script it starts does inside, nobody can see here.
fn asks_root(line: &str) -> AsksRoot {
    let part = |c: char| !(c.is_alphanumeric() || "-_.".contains(c));
    let tools = ["sudo", "doas", "pkexec"];
    if !line.split(part).any(|word| tools.contains(&word)) {
        return AsksRoot::No;
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@,+% ".contains(c);
    let mut words = line.split_whitespace().peekable();
    let sudo = matches!(words.next(), Some("sudo" | "/usr/bin/sudo"));
    words.next_if_eq(&"-n");
    let command: Vec<String> = words.map(String::from).collect();
    let named = |w: &String| !w.starts_with('-') && !w.contains('=');
    match sudo && line.trim().chars().all(plain) && command.first().is_some_and(named) {
        true => AsksRoot::Command(command),
        false => AsksRoot::Unclear,
    }
}

fn asks_nothing(lines: &[String]) -> bool {
    let options = |l: &String| l.trim_start().strip_prefix("Options:").map(String::from);
    let mut options = lines.iter().filter_map(options);
    options.any(|l| l.split(',').any(|o| o.trim() == "!authenticate"))
}

/// How pacman words a question. A scriptlet or a progress line may end in `?` or `:` too.
fn pacmans_own(partial: &str) -> bool {
    let line = partial.trim_end_matches(' ');
    // The second line of its question about a corrupt download.
    line == "Do you want to delete it? [Y/n]"
        || line.starts_with(":: ") && (line.ends_with("[Y/n]") || line.ends_with("[y/N]"))
}

/// Shown, never written. `None` where a program is not where the line would say.
fn rule(commands: &[&[String]], exists: impl Fn(&Path) -> bool) -> Option<String> {
    let user = std::env::var("USER").unwrap_or_default();
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    // All capitals is `ALL` or an alias to sudo.
    let lower = user.chars().any(|c| c.is_ascii_lowercase());
    let user = match lower && user.chars().all(plain) {
        true => user,
        false => "YOU".into(),
    };
    let escape = |word: &String| {
        let special = |c| ",:=\\*?[]! ".contains(c);
        word.chars()
            .flat_map(|c| special(c).then_some('\\').into_iter().chain([c]))
            .collect::<String>()
    };
    let line = |command: &&[String]| {
        let (program, args) = command.split_first()?;
        // An absolute path stays as it is.
        let program = Path::new("/usr/bin").join(program);
        let mut words = vec![escape(&program.to_str()?.to_string())];
        words.extend(args.iter().map(escape));
        // Without it the rule would allow any arguments.
        words.extend(args.is_empty().then(|| "\"\"".into()));
        exists(&program).then(|| words.join(" "))
    };
    let commands: Vec<String> = commands.iter().map(line).collect::<Option<_>>()?;
    Some(format!(
        "One way in, a rule you add yourself with `sudo visudo -f /etc/sudoers.d/paclens`:\n{user} ALL=(root) NOPASSWD: {}\nREADME, \"Unattended updates\", has the others and what each gives away.",
        commands.join(", ")
    ))
}

#[derive(Debug, Serialize)]
struct Need {
    /// question, password, stopped, aur, flatpak, config_file, reboot, service, news
    kind: &'static str,
    what: String,
    items: Vec<String>,
    command: Option<String>,
}

fn need(kind: &'static str, what: String, items: Vec<String>, command: &str) -> Need {
    let command = (!command.is_empty()).then(|| command.to_string());
    Need {
        kind,
        what,
        items,
        command,
    }
}

#[derive(Debug, Serialize)]
struct Step {
    source: String,
    label: String,
    command: String,
    /// done, failed, stopped, skipped, needs_person
    result: &'static str,
    detail: Option<String>,
    /// A failure `ignore_failures` leaves out of the exit code.
    ignored: bool,
}

#[derive(Debug, Serialize)]
struct Report {
    /// done, failed, needs_person
    result: &'static str,
    steps: Vec<Step>,
    /// Routine questions answered with yes, by who asked.
    answered: Vec<&'static str>,
    changed: Vec<Change>,
    more_changed: usize,
    needs_person: Vec<Need>,
    log: PathBuf,
}

impl Report {
    fn of(
        config: &Config,
        plan: &ActionPlan,
        ran: &ExecutionReport,
        alone: &Alone,
        tool: Option<&str>,
    ) -> Self {
        let ends = alone.ends.borrow();
        let mut ends = ends.iter();
        let mut needs = Vec::new();
        let mut steps = Vec::new();
        for (step, done) in plan.steps.iter().zip(&ran.steps) {
            let argv = executor::effective_command(step, tool);
            let end = match done.status {
                StepStatus::Skipped { .. } => None,
                _ => ends.next(),
            };
            let source = step.source_id.to_string();
            let again = match step.source_id.as_str() {
                "pre-hook" | "post-hook" => "paclens update".to_string(),
                id => format!("paclens update {id}"),
            };
            let again = match step.kind {
                ActionKind::Restart => "paclens restart".to_string(),
                _ => again,
            };
            let (result, detail) = match &done.status {
                StepStatus::Succeeded => ("done", None),
                StepStatus::Skipped { reason } if reason == NOT_STARTED => {
                    let what = format!("{}: {reason}", step.label);
                    needs.push(need("stopped", what, Vec::new(), &again));
                    ("stopped", Some(reason.clone()))
                }
                StepStatus::Skipped { reason } => ("skipped", Some(reason.clone())),
                StepStatus::Failed { detail } => {
                    let stop = end.and_then(|e| e.stop.as_ref());
                    let last = end.and_then(|e| e.last.last());
                    match (stop, end) {
                        (Some(Stop::Question(text)), _) => {
                            let what = format!("{} asked: {text}", step.label);
                            needs.push(need("question", what, Vec::new(), &again));
                            ("needs_person", Some(text.clone()))
                        }
                        (Some(stop), _) => {
                            let why = match stop {
                                Stop::Silent => "stopped: it was silent for too long",
                                _ => "stopped from outside",
                            };
                            let what = format!("{} {why}", step.label);
                            needs.push(need("stopped", what, Vec::new(), &again));
                            ("stopped", Some(why.into()))
                        }
                        (_, Some(e)) if e.password() => {
                            let what = format!("{} wanted a password", step.label);
                            needs.push(need("password", what, Vec::new(), &again));
                            ("needs_person", last.cloned())
                        }
                        _ => (
                            "failed",
                            Some(last.map_or(detail.clone(), |l| format!("{detail}: {l}"))),
                        ),
                    }
                }
            };
            if end.is_some_and(|e| e.still_runs) {
                let what = format!("{} did not stop and may still run", step.label);
                needs.push(need("stopped", what, Vec::new(), ""));
            }
            steps.push(Step {
                source,
                label: step.label.clone(),
                command: crate::format::display_command(&argv),
                result,
                detail,
                ignored: result == "failed" && config.update.ignores(&step.source_id),
            });
        }
        // Before `ignore_failures`: a failure can be ignored, a stop cannot.
        let result = if !needs.is_empty() {
            "needs_person"
        } else if ran.fatal(|id| config.update.ignores(id)) > 0 {
            "failed"
        } else {
            "done"
        };
        Self {
            result,
            steps,
            answered: alone.answered.borrow().clone(),
            changed: Vec::new(),
            more_changed: 0,
            needs_person: needs,
            log: ran.log_path.clone(),
        }
    }

    fn text(&self, s: &Styles) -> String {
        let mut out = match self.result {
            "done" if self.steps.is_empty() => s.summary_ok("nothing to update"),
            "done" => s.summary_ok("done"),
            "failed" => s.error("failed"),
            _ => s.warn("a person is needed"),
        };
        out.push('\n');
        for step in &self.steps {
            let mark = match step.result {
                "done" => s.success(s.check()),
                "skipped" => s.bullet().to_string(),
                _ => s.error(s.cross()),
            };
            let detail = step.detail.as_ref().map(|d| format!("  {d}"));
            let ignored = if step.ignored { " (ignored)" } else { "" };
            out.push_str(&format!(
                "  {mark} {}  {}{ignored}{}\n",
                step.label,
                step.result.replace('_', " "),
                detail.unwrap_or_default()
            ));
        }
        if !self.changed.is_empty() {
            out.push_str("  changed while it ran\n");
        }
        for c in &self.changed {
            let none = || "-".to_string();
            out.push_str(&format!(
                "    {} {} -> {}\n",
                c.name,
                c.from.clone().unwrap_or_else(none),
                c.to.clone().unwrap_or_else(none)
            ));
        }
        if self.more_changed > 0 {
            out.push_str(&format!("    {} more\n", self.more_changed));
        }
        for n in &self.needs_person {
            let items = match n.items.len() {
                0 => String::new(),
                _ => format!(": {}", n.items.join(", ")),
            };
            out.push_str(&format!("  {} {}{items}\n", s.warn("!"), n.what));
            if let Some(command) = &n.command {
                out.push_str(&format!("    $ {command}\n"));
            }
        }
        out.push_str(&format!(
            "{}\n",
            s.dim(&format!("log {}", self.log.display()))
        ));
        out
    }
}

fn left(scan: &ScanResult, since: Option<chrono::DateTime<chrono::FixedOffset>>) -> Vec<Need> {
    let mut out = Vec::new();
    let mut add = |kind, what: &str, items: Vec<String>, command: &str| {
        if !items.is_empty() {
            let items = items.iter().map(|i| one_line(i, 300)).collect();
            out.push(need(kind, what.into(), items, command));
        }
    };
    let aur = scan
        .updates
        .iter()
        .filter(|u| u.source_id == SourceId::aur());
    let aur = aur.map(|u| u.package_name.clone()).collect();
    add(
        "aur",
        "AUR updates are left to you",
        aur,
        "paclens update aur",
    );
    if scan.distro.updater().is_some() {
        let names = |u: &&PendingUpdate| u.source_id == SourceId::pacman();
        let system = scan.updates.iter().filter(names);
        let system = system.map(|u| u.package_name.clone()).collect();
        add(
            "system",
            "system updates are left to you",
            system,
            "paclens update pacman",
        );
    }
    let mut flatpaks = Vec::new();
    for u in &scan.updates {
        if u.source_id == SourceId::flatpak() && !flatpaks.contains(&u.package_name) {
            flatpaks.push(u.package_name.clone());
        }
    }
    add(
        "flatpak",
        "Flatpak updates are left to you",
        flatpaks,
        "paclens update flatpak",
    );
    let files = crate::analyzer::pacfiles::review_order(&scan.pacfiles);
    let files = files.into_iter().map(|f| f.path.clone()).collect();
    add(
        "config_file",
        "config files to merge",
        files,
        "paclens cleanup --all",
    );
    let reboot = scan.kernel.as_ref().and_then(|k| k.due());
    add(
        "reboot",
        "a reboot is due",
        reboot.into_iter().collect(),
        "",
    );
    let stale = crate::analyzer::stale_units(&scan.stale_processes);
    // Only what `paclens restart` could restart: not a login session, not this run's own unit.
    let own = scanner::own_units();
    let stale = stale.into_iter().filter(|u| u.restart_command().is_some());
    let stale = stale.map(|u| u.unit).filter(|u| !own.contains(u)).collect();
    add(
        "service",
        "services still run replaced files",
        stale,
        "paclens restart",
    );
    let news = crate::analyzer::news::relevant(scan, since).into_iter();
    let news = news.map(|r| r.item.title.clone()).collect();
    add(
        "news",
        "Arch news about what is installed",
        news,
        "https://archlinux.org/news/",
    );
    out
}

/// pacman's must have ended well or been seen to write: one that failed on the lock did nothing.
fn sources_run(plan: &ActionPlan, ran: &ExecutionReport, wrote: bool) -> Vec<SourceId> {
    let steps = plan.steps.iter().zip(&ran.steps);
    let ran = steps.filter(|(step, end)| match step.pacman_db {
        true => wrote || end.status == StepStatus::Succeeded,
        false => end.status.ran(),
    });
    let mut ids: Vec<_> = ran.map(|(step, _)| step.source_id.clone()).collect();
    // A package can move between the two while pacman runs.
    if ids.contains(&SourceId::pacman()) {
        ids.push(SourceId::aur());
    }
    ids
}

/// A source that could not be read in one of the scans says nothing, nor does one this run left
/// alone.
fn diff(before: &ScanResult, after: &ScanResult, ran: &[SourceId]) -> Vec<Change> {
    let read = |scan: &ScanResult, id: &SourceId| {
        let mut sources = scan.sources.iter();
        sources.any(|s| &s.id == id && s.available && s.scan_error.is_none())
    };
    let versions = |scan: &ScanResult| -> BTreeMap<_, _> {
        let both = |id: &SourceId| ran.contains(id) && read(before, id) && read(after, id);
        let packages = scan.packages.iter().filter(|p| both(&p.source_id));
        let entry = |p: &crate::model::Package| {
            // A package can move between the two; it is one package.
            let id = match p.source_id == SourceId::aur() {
                true => "pacman".to_string(),
                false => p.source_id.to_string(),
            };
            let place = p.flatpak_ref.clone().unwrap_or_default();
            ((id, p.name.clone(), place), p.version.clone())
        };
        packages.map(entry).collect()
    };
    let (old, new) = (versions(before), versions(after));
    let mut keys: Vec<_> = old.keys().chain(new.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| old.get(*k) != new.get(*k))
        .map(|k| Change {
            source: k.0.clone(),
            name: k.1.clone(),
            from: old.get(k).cloned(),
            to: new.get(k).cloned(),
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_a_rule_without_a_password_counts() {
        let lines = |options: &str| {
            let text = format!(
                "Sudoers entry: /etc/sudoers.d/x\n    RunAsUsers: root\n{options}    Commands:\n        /usr/bin/pacman -Syu\n    Matched: /usr/bin/pacman -Syu"
            );
            text.lines().map(String::from).collect::<Vec<_>>()
        };
        assert!(asks_nothing(&lines("    Options: !authenticate\n")));
        assert!(asks_nothing(&lines("    Options: setenv, !authenticate\n")));
        assert!(!asks_nothing(&lines("    Options: authenticate\n")));
        assert!(!asks_nothing(&lines("")));
        assert!(!asks_nothing(&["    Matched: !authenticate".to_string()]));
    }

    #[test]
    fn only_a_plain_sudo_in_a_hook_can_be_checked() {
        let command = |text: &str| AsksRoot::Command(text.split(' ').map(String::from).collect());
        assert_eq!(asks_root("echo pseudo; sync"), AsksRoot::No);
        assert_eq!(asks_root("sudo snapper create"), command("snapper create"));
        assert_eq!(asks_root("/usr/bin/sudo -n x a=b"), command("x a=b"));
        for line in [
            "sudo -u me x",
            "sudo A=b x",
            "sudo x && y",
            "cd /; sudo x",
            "sudo x $HOME",
            "sudo",
            "doas x",
            "echo $(pkexec x)",
        ] {
            assert_eq!(asks_root(line), AsksRoot::Unclear, "{line}");
        }
    }

    #[test]
    fn pacmans_terminal_stays_open_until_it_ends() {
        let mut alone = Alone::new(&Config::default(), true);
        alone.log = "/nowhere/pacman.log".into();
        alone.grace = Duration::from_millis(100);
        // It ignores ^C, and would die of a hang-up.
        let script = "trap '' INT; sleep 2; echo ended";
        let argv = ["/bin/sh", "-c", script, "pacman"].map(String::from);
        let run = on_terminal(pty::spawn(&argv, 50, 200).unwrap()).unwrap();
        let silence = Duration::from_millis(300);
        let end = alone.watch(run, &argv, silence, false).unwrap();
        assert_eq!((&end.stop, end.code), (&Some(Stop::Silent), Some(0)));
        assert!(end.last.iter().any(|l| l.ends_with("ended")) && !end.still_runs);
    }

    #[test]
    fn a_login_session_is_no_service_to_restart() {
        use crate::analyzer::services::{StaleProcess, UnitScope};
        let mut scan = ScanResult::empty();
        scan.stale_processes = ["session-8.scope", "syncthing.service"]
            .map(|unit| StaleProcess {
                pid: 1,
                comm: "x".into(),
                unit: Some(unit.into()),
                scope: Some(UnitScope::User),
                file: String::new(),
            })
            .into();
        let needs = left(&scan, None);
        assert_eq!(needs.len(), 1);
        assert_eq!(needs[0].items, ["syncthing.service"]);
    }

    #[test]
    fn only_a_source_whose_step_ran_counts() {
        let scan = |version: &str| {
            let mut scan = crate::cli::overlaps::tests::scan();
            for p in &mut scan.packages {
                p.version = version.into();
            }
            scan
        };
        let (old, new) = (scan("1"), scan("2"));
        assert!(diff(&old, &new, &[]).is_empty());
        let some = diff(&old, &new, &[SourceId::pacman()]);
        assert!(!some.is_empty() && some.iter().all(|c| c.source == "pacman"));
    }

    #[test]
    fn the_rule_names_the_exact_commands() {
        let update = ["pacman", "-Syu"].map(String::from);
        let odd = ["x", "a=b,c"].map(String::from);
        let rule = |commands: &[&[String]]| super::rule(commands, |p| !p.ends_with("gone"));
        let text = rule(&[&update, &odd]).unwrap();
        assert!(
            text.contains("NOPASSWD: /usr/bin/pacman -Syu, /usr/bin/x a\\=b\\,c\n"),
            "{text}"
        );
    }

    #[test]
    fn a_rule_is_never_wider_than_the_command() {
        let rule = |command: &str| {
            let command = [command.to_string()];
            super::rule(&[&command], |p| !p.ends_with("gone"))
        };
        assert!(
            rule("sync")
                .unwrap()
                .contains("NOPASSWD: /usr/bin/sync \"\"\n")
        );
        let own = rule("/opt/x").unwrap();
        assert!(own.contains("NOPASSWD: /opt/x \"\"\n"), "{own}");
        assert_eq!(rule("gone"), None);
    }

    #[test]
    fn only_pacmans_wording_is_its_question() {
        for yes in [
            ":: Import PGP key X? [Y/n] ",
            ":: Replace a with b? [y/N]",
            "Do you want to delete it? [Y/n] ",
        ] {
            assert!(pacmans_own(yes), "{yes}");
        }
        for no in [
            "(3/9) installing foo:",
            "Continue?",
            "Continue? [Y/n] ",
            ":: Continue?",
            ":: Really? [Y/n] y",
            "[1/3]",
        ] {
            assert!(!pacmans_own(no), "{no}");
        }
    }

    #[test]
    fn a_refused_password_is_told_from_other_failures() {
        let end = |code, line: &str| End {
            code: Some(code),
            last: vec![line.into(), "bye".into()],
            ..End::default()
        };
        assert!(end(1, "sudo: a password is required").password());
        assert!(!end(0, "sudo: a password is required").password());
        assert!(!end(1, "error: no password in the config").password());
    }
}
