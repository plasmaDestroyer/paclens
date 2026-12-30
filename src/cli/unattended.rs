//! `paclens update --unattended`: an update with nobody there (design §13,
//! 2026-12-30). It answers only what full auto answers. Any other question, a
//! password or a silence that lasts ends that step, and the exit code says a
//! person is needed.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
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
use crate::model::{ActionPlan, ScanResult, SourceId};
use crate::providers::SystemCommandRunner;
use crate::update_view::live::{LogTail, Transcript};
use crate::update_view::log_line::{LogEvent, classify_log};
use crate::update_view::screen::Settler;
use crate::update_view::screen_line::may_be_question;
use crate::{planner, scanner};

const TICK: Duration = Duration::from_millis(50);
/// For a stopped tool to clean up. pacman finishes the package it is at.
const GRACE: Duration = Duration::from_secs(20);
/// For sudo and a SUDO_ASKPASS program, before anything has started.
const LOGIN: Duration = Duration::from_secs(60);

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
    if options.dry_run {
        return preview(config, options, s);
    }
    let mut log = UpdateLog::open_default()?;
    log.asked = asked;
    let done = update(config, options, &mut log);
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

/// What would run, and whether it could with nobody there.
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
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let mut scan = scanner::scan_and_store(&runner, config)?;
    let known: Vec<&str> = scan.sources.iter().map(|s| s.id.as_str()).collect();
    filter.check(&known)?;
    if filter.allows(&SourceId::npm()) {
        scanner::check_npm(&mut scan, &runner);
    }
    let plan = planner::plan_full_upgrade(&scan, |id| filter.allows(id) && *id != aur);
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
    let lock = scanner::probe_db_lock();
    lock.blocks(plan).then(|| lock.explain(tool)).flatten()
}

fn preview(config: &Config, options: &Options, s: &Styles) -> anyhow::Result<()> {
    #[derive(Serialize)]
    struct Payload<'a> {
        unattended: bool,
        update: Vec<String>,
        #[serde(flatten)]
        run: Preview<'a>,
    }
    let Ready { plan, tool, .. } = prepare(config, options)?;
    // No SUDO_ASKPASS program for a preview: it may put up a window.
    let root = Alone::new(config, true).root(&plan, tool, None);
    let blocked = (!config.update.unattended)
        .then(|| OFF.to_string())
        .or_else(|| locked(&plan, tool))
        .or_else(|| match std::env::var_os("SUDO_ASKPASS") {
            Some(_) if tool == Some("sudo") => None,
            _ => root.err().map(|e| format!("{e:#}")),
        });
    let mut run = Preview::of(
        &plan,
        tool,
        (false, false, false),
        blocked.as_deref(),
        config,
    );
    run.alone();
    if options.format == OutputFormat::Json {
        let payload = Payload {
            unattended: true,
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
    for step in &plan.steps {
        let command = executor::effective_command(step, tool);
        println!("$ {}", crate::format::display_command(&command));
    }
    Ok(())
}

fn update(config: &Config, options: &Options, log: &mut UpdateLog) -> anyhow::Result<Report> {
    anyhow::ensure!(config.update.unattended, Kind::NeedsPerson.stop(OFF));
    let since = crate::analyzer::news::last_upgrade(&crate::analyzer::history::parse(
        &scanner::pacman_log(),
    ));
    let Ready { scan, plan, tool } = prepare(config, options)?;
    if plan.is_empty() {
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
    alone.login = alone.root(&plan, tool, std::env::var_os("SUDO_ASKPASS"))?;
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
            let new = diff(&scan, after).into_iter().filter(|c| !known(c));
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

// --- running ---------------------------------------------------------------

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
    Askpass(std::ffi::OsString),
}

#[derive(Debug, Clone, PartialEq)]
enum Stop {
    Question(String),
    Silent,
    Signal,
}

/// How one command ended.
struct End {
    argv: Vec<String>,
    code: Option<i32>,
    stop: Option<Stop>,
    /// Its last lines, cleaned.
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
    /// Progress goes to stderr: stdout is for the one JSON object.
    json: bool,
    log_from: String,
    ends: RefCell<Vec<End>>,
    answered: RefCell<Vec<&'static str>>,
}

/// A command and the ways into it.
struct Running {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    reader: Box<dyn Read + Send>,
    pid: u32,
    /// Set for a command on its own terminal.
    pty: Option<pty::Pty>,
}

impl Alone {
    fn new(config: &Config, json: bool) -> Self {
        Self {
            login: Login::Quiet,
            silence: Duration::from_secs(config.update.unattended_silence_secs.max(1)),
            json,
            log_from: scanner::pacman_log_mark(),
            ends: RefCell::default(),
            answered: RefCell::default(),
        }
    }

    fn say(&self, line: &str) {
        // A reader that went away is no reason to stop.
        let _ = match self.json {
            true => writeln!(io::stderr(), "{line}"),
            false => writeln!(io::stdout(), "{line}"),
        };
    }

    /// Find a way to root for every step that needs one, before the first.
    fn root(
        &self,
        plan: &ActionPlan,
        tool: Option<&str>,
        askpass: Option<std::ffi::OsString>,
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
        let ask = |words: &[&str], command: &[String]| {
            let words = words.iter().map(|w| w.to_string());
            let argv: Vec<String> = words.chain(command.iter().cloned()).collect();
            self.quietly(&argv, &[])
        };
        let let_in = |end: anyhow::Result<End>| end.is_ok_and(|e| e.code == Some(0));
        if let_in(ask(&["sudo", "-n", "-v"], &[])) {
            return Ok(Login::Quiet);
        }
        // A rule for just these commands does not satisfy `-v`.
        if commands.iter().all(|command| {
            let rule = ask(&["sudo", "-n", "-l", "-l", "--"], command);
            rule.is_ok_and(|e| e.code == Some(0) && asks_nothing(&e.last))
        }) {
            return Ok(Login::Quiet);
        }
        let Some(program) = askpass.filter(|p| !p.is_empty()) else {
            return Err(Kind::NeedsPerson.stop(format!(
                "sudo wants a password and nobody is here: nothing ran.\n{}",
                rule(&commands)
            )));
        };
        let once = AskOnce::new(&program)?;
        let argv = ["sudo", "-A", "-v"].map(String::from);
        let end = self.quietly(&argv, &once.env())?;
        if end.code == Some(0) {
            return Ok(Login::Askpass(program));
        }
        let said = end.last.last().map_or("no answer", String::as_str);
        Err(Kind::NeedsPerson.stop(format!(
            "SUDO_ASKPASS did not get sudo unlocked ({said}): nothing ran"
        )))
    }

    /// Run without a terminal and without showing it.
    fn quietly(&self, argv: &[String], env: &[(&str, std::ffi::OsString)]) -> anyhow::Result<End> {
        self.watch(piped(argv, env, false)?, argv, LOGIN, false)
    }

    fn step(&self, argv: &[String], may_sudo: bool) -> anyhow::Result<Option<i32>> {
        anyhow::ensure!(!STOP.load(Ordering::Relaxed), "stopped before it began");
        let from = (executor::LOG_FROM, self.log_from.clone().into());
        let end = if may_sudo && argv.first().is_some_and(|p| p == "sudo") {
            let mut env = vec![from, ("LC_ALL", "C.UTF-8".into())];
            let mut argv = argv.to_vec();
            let once = match &self.login {
                Login::Quiet => None,
                Login::Askpass(program) => Some(AskOnce::new(program)?),
            };
            argv.insert(1, if once.is_some() { "-A" } else { "-n" }.into());
            env.extend(once.iter().flat_map(AskOnce::env));
            let mut pty = pty::spawn_in(&argv, 50, 200, None, &env)?;
            let running = Running {
                reader: std::mem::replace(&mut pty.reader, Box::new(io::empty())),
                pid: pty.child.process_id().context("it has no pid")?,
                child: std::mem::replace(&mut pty.child, Box::new(Gone)),
                pty: Some(pty),
            };
            self.watch(running, &argv, self.silence, true)?
        } else {
            self.watch(piped(argv, &[from], !may_sudo)?, argv, self.silence, true)?
        };
        let code = match (&end.stop, end.code) {
            // Stopped is never a success, whatever it says itself.
            (Some(_), Some(0)) => None,
            (_, code) => code,
        };
        let still_runs = end.still_runs;
        self.ends.borrow_mut().push(End {
            argv: argv.to_vec(),
            ..end
        });
        anyhow::ensure!(!still_runs, "it did not stop and still runs");
        Ok(code)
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
        // What pacman printed can be read back: `paclens transcript`.
        let pacman = run.pty.is_some() && argv.iter().any(|a| a == "pacman");
        let mut transcript = pacman
            .then(scanner::cache::cache_dir)
            .and_then(Result::ok)
            .and_then(|dir| Transcript::create(&dir, &argv.join(" "), 200).ok());
        let mut log = LogTail::open(Path::new(super::history::PACMAN_LOG));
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
        let (mut writing, mut judged) = (false, false);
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
                match classify_log(&line) {
                    Some((_, LogEvent::TxStarted)) => writing = true,
                    Some((_, LogEvent::TxCompleted | LogEvent::TxFailed)) => writing = false,
                    _ => {}
                }
                if let Some(t) = &mut transcript {
                    t.log_line(&line);
                }
            }
            if let Some(status) = run.child.try_wait()? {
                break Some(status);
            }
            if let Some((_, since)) = &stop {
                if since.elapsed() > GRACE {
                    break None;
                }
                std::thread::sleep(TICK);
                continue;
            }
            let writing = writing && run.pty.is_some();
            let partial = settler.partial();
            let asks = run.pty.is_some() && may_be_question(&partial) && !writing;
            let why = if STOP.load(Ordering::Relaxed) && !writing {
                Some(Stop::Signal)
            } else if heard.elapsed() >= silence {
                Some(Stop::Silent)
            } else if asks && heard.elapsed() >= full_auto::NOBODY_CAME {
                let rows = settler.tail(8);
                let text = match partial.contains("[Y/n]") || partial.contains("[y/N]") {
                    true => partial.clone(),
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
                }
            }
            std::thread::sleep(TICK);
        };
        let on_terminal = run.pty.is_some();
        run.close(status.is_none());
        while let Ok(bytes) = rx.recv_timeout(Duration::from_millis(200)) {
            if let Some(t) = &mut transcript {
                t.record(start.elapsed(), &bytes);
            }
            keep(settler.feed(&if on_terminal { bytes } else { crlf(&bytes) }));
        }
        let rest = settler.partial();
        let code = status.as_ref().and_then(pty::exit_code);
        let mut stop = stop.map(|(why, _)| why);
        // It asked, found no input and gave up.
        if stop.is_none() && code != Some(0) && !on_terminal && may_be_question(&rest) {
            stop = Some(Stop::Question(one_line(&rest, 600)));
        }
        keep(vec![rest]);
        Ok(End {
            argv: argv.to_vec(),
            code,
            stop,
            last,
            still_runs: status.is_none() && on_terminal,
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

/// `argv` in a session of its own: no input, no terminal, one pipe for all it
/// prints. `locked`: it has no use for sudo, so it is not told of a way in.
fn piped(
    argv: &[String],
    env: &[(&str, std::ffi::OsString)],
    locked: bool,
) -> anyhow::Result<Running> {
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
    if locked {
        cmd.env_remove("SUDO_ASKPASS");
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

    /// `alive`: it did not stop. A terminal is hung up; pacman is never
    /// killed, so it can still end the package it is at.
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

/// Stands in for a child that was moved out.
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

    fn announce(&self, header: &str) {
        self.say(header);
    }
}

/// sudo asks a SUDO_ASKPASS program again after a wrong password, and three
/// of those can lock the account. This stands in front of it and works once.
struct AskOnce {
    script: PathBuf,
    program: std::ffi::OsString,
}

impl AskOnce {
    fn new(program: &std::ffi::OsStr) -> anyhow::Result<Self> {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let script =
            scanner::cache::cache_dir()?.join(format!("askpass-{}-{n}", std::process::id()));
        let _ = std::fs::remove_file(&script);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&script)?;
        file.write_all(
            b"#!/bin/sh\n/usr/bin/rm -- \"$0\" || exit 1\nexec \"$PACLENS_ASKPASS\" \"$@\"\n",
        )?;
        Ok(Self {
            script,
            program: program.to_os_string(),
        })
    }

    fn env(&self) -> Vec<(&'static str, std::ffi::OsString)> {
        vec![
            ("SUDO_ASKPASS", self.script.clone().into_os_string()),
            ("PACLENS_ASKPASS", self.program.clone()),
        ]
    }
}

impl Drop for AskOnce {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.script);
    }
}

/// Does the rule `sudo -ll <command>` printed need no password?
fn asks_nothing(lines: &[String]) -> bool {
    let options = |l: &String| l.trim_start().strip_prefix("Options:").map(String::from);
    let mut options = lines.iter().filter_map(options);
    options.any(|l| l.split(',').any(|o| o.trim() == "!authenticate"))
}

/// A sudoers line for exactly these commands. Shown, never written.
fn rule(commands: &[&[String]]) -> String {
    let user = std::env::var("USER").unwrap_or_default();
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    let user = match !user.is_empty() && user.chars().all(plain) {
        true => user,
        false => "YOU".into(),
    };
    let escape = |word: &String| {
        let special = |c| ",:=\\*?[]! ".contains(c);
        word.chars()
            .flat_map(|c| special(c).then_some('\\').into_iter().chain([c]))
            .collect::<String>()
    };
    let commands: Vec<String> = commands
        .iter()
        .map(|c| c.iter().map(escape).collect::<Vec<_>>().join(" "))
        .map(|c| format!("/usr/bin/{c}"))
        .collect();
    format!(
        "One way in, a rule you add yourself with `sudo visudo -f /etc/sudoers.d/paclens`:\n{user} ALL=(root) NOPASSWD: {}\nREADME, \"Unattended updates\", has the others and what each gives away.",
        commands.join(", ")
    )
}

// --- the report ------------------------------------------------------------

#[derive(Debug, Serialize)]
struct Need {
    /// question, password, stopped, aur, config_file, reboot, service, news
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
    /// done, failed, skipped, needs_person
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
        let mut needs = Vec::new();
        let mut steps = Vec::new();
        for (step, done) in plan.steps.iter().zip(&ran.steps) {
            let argv = executor::effective_command(step, tool);
            let end = ends.iter().find(|e| e.argv == argv);
            let source = step.source_id.to_string();
            let again = match step.source_id.as_str() {
                "pre-hook" | "post-hook" => "paclens update".to_string(),
                id => format!("paclens update {id}"),
            };
            let (result, detail) = match &done.status {
                StepStatus::Succeeded => ("done", None),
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
                        (_, Some(e)) if e.password() => {
                            let what = format!("{} wanted a password", step.label);
                            needs.push(need("password", what, Vec::new(), &again));
                            ("needs_person", last.cloned())
                        }
                        (Some(Stop::Silent), _) => {
                            ("failed", Some("stopped: it was silent for too long".into()))
                        }
                        (Some(Stop::Signal), _) => ("failed", Some("stopped from outside".into())),
                        _ => (
                            "failed",
                            Some(last.map_or(detail.clone(), |l| format!("{detail}: {l}"))),
                        ),
                    }
                }
            };
            if end.is_some_and(|e| e.still_runs) {
                let what = format!("{} did not stop and may still run", step.label);
                needs.push(need("stopped", what, Vec::new(), "pgrep -a pacman"));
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
        // A post-command's failure never counts, but its question still does.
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

/// What waits for a person, whatever this run did.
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
    let stale = stale.into_iter().map(|u| u.unit).collect();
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

/// Versions that differ between two scans. A source that could not be read in
/// one of them says nothing.
fn diff(before: &ScanResult, after: &ScanResult) -> Vec<Change> {
    let read = |scan: &ScanResult, id: &SourceId| {
        let mut sources = scan.sources.iter();
        sources.any(|s| &s.id == id && s.available && s.scan_error.is_none())
    };
    let versions = |scan: &ScanResult| -> BTreeMap<_, _> {
        let both = |id: &SourceId| read(before, id) && read(after, id);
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
    fn the_rule_names_the_exact_commands() {
        let update = ["pacman", "-Syu"].map(String::from);
        let odd = ["x", "a=b,c"].map(String::from);
        let text = rule(&[&update, &odd]);
        assert!(
            text.contains("NOPASSWD: /usr/bin/pacman -Syu, /usr/bin/x a\\=b\\,c\n"),
            "{text}"
        );
    }

    #[test]
    fn a_refused_password_is_told_from_other_failures() {
        let end = |code, line: &str| End {
            argv: Vec::new(),
            code: Some(code),
            stop: None,
            last: vec![line.into(), "bye".into()],
            still_runs: false,
        };
        assert!(end(1, "sudo: a password is required").password());
        assert!(!end(0, "sudo: a password is required").password());
        assert!(!end(1, "error: no password in the config").password());
    }
}
