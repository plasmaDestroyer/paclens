//! The inline execution console's engine: runs a plan on a worker thread with
//! a **pty**, streaming the raw byte stream to the TUI (which feeds a vt100
//! screen) and forwarding typed keys verbatim — exact passthrough, no
//! terminal suspend (user decision 2026-07-08, design §13).
//!
//! A pty means sudo, doas, pkexec and pacman all see a real terminal: their
//! own prompts, echo control, colors and progress bars work untouched. The
//! password is handled by the child's echo-off, never stored (design §11).
//!
//! Logging records commands and exit codes (design §11); the output stream
//! itself is terminal noise (escape codes, progress redraws) and stays out.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crate::executor::{
    self, ExecutionReport, StepReport, StepStatus, UpdateLog, full_auto, pty, skip_reason,
};
use crate::format::{display_command, sh_quote};
use crate::model::{ActionPlan, ActionStep};
use crate::update_view::live::{RECORD, RECORD_END, Recorder, is_pacman_transaction};

enum Guard {
    None,
    PacmanDb,
    Migration,
}

/// What the worker streams back to the event loop.
pub enum ExecEvent {
    Step(String),
    Status(String, Vec<(usize, String)>),
    Prime(bool),
    Pacman(Vec<u8>),
    Progress {
        exited: usize,
        total: usize,
    },
    /// A routine question could not be tied to its program: the user answers.
    Unanswered,
    /// A chunk of raw pty output (escape codes included — vt100 renders it).
    Bytes(Vec<u8>),
    /// The whole session finished; the report is final.
    Done(ExecutionReport),
    /// The session could not even start (e.g. the update log failed to open).
    Failed(String),
}

enum Input {
    Keys(pty::Typed),
    Secret(pty::Typed),
    Proceed(pty::Typed),
    /// Say yes to the routine question this program is asking (#27).
    Yes(&'static str),
}

/// Handles to a running session: events out, forwarded key bytes in.
pub struct ExecSession {
    pub events: mpsc::Receiver<ExecEvent>,
    input: mpsc::Sender<Input>,
}

impl ExecSession {
    /// Forward raw bytes (typed keys) to the running command's pty.
    /// Best-effort: after the command exits there is nobody to receive them.
    pub fn forward(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Keys(pty::Typed(bytes)));
    }

    /// Keys for pacman's question: dropped once pacman is no longer the step.
    pub fn proceed(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Proceed(pty::Typed(bytes)));
    }

    pub fn secret(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Secret(pty::Typed(bytes)));
    }

    /// Say yes to `asker`'s question, if it is still the one waiting.
    pub fn say_yes(&self, asker: &'static str) {
        let _ = self.input.send(Input::Yes(asker));
    }
}

/// Start the session on a worker thread. `size` is the console viewport in
/// (rows, cols) — the pty is created to match so full-screen output wraps
/// correctly. `log_dir` overrides the default update-log location (the
/// hermetic seam for tests).
pub fn start(
    plan: ActionPlan,
    tool: Option<String>,
    size: (u16, u16),
    log_dir: Option<std::path::PathBuf>,
    update: crate::config::schema::Update,
) -> ExecSession {
    let (event_tx, events) = mpsc::channel();
    let (input, input_rx) = mpsc::channel::<Input>();

    std::thread::spawn(move || run_session(plan, tool, size, log_dir, &update, event_tx, input_rx));

    ExecSession { events, input }
}

fn run_session(
    plan: ActionPlan,
    tool: Option<String>,
    size: (u16, u16),
    log_dir: Option<std::path::PathBuf>,
    update: &crate::config::schema::Update,
    events: mpsc::Sender<ExecEvent>,
    input: mpsc::Receiver<Input>,
) {
    let opened = match &log_dir {
        Some(dir) => UpdateLog::open_in(dir),
        None => UpdateLog::open_default(),
    };
    let mut log = match opened {
        Ok(log) => log,
        Err(err) => {
            let _ = events.send(ExecEvent::Failed(format!("{err:#}")));
            return;
        }
    };
    let tool = tool.as_deref();

    log.line("update session started");
    let run_ids: Vec<&str> = plan
        .steps
        .iter()
        .filter(|s| skip_reason(s, tool).is_none())
        .map(|s| s.source_id.as_str())
        .collect();
    log.line(&format!("sources: [{}]", run_ids.join(", ")));

    // The whole run is one shell session on one pty. sudo caches a password
    // per terminal session, so a fresh pty per step asked again for pacman
    // and again for the AUR helper; one session asks once (2026-10-08).
    let mut steps: Vec<StepReport> = Vec::new();
    let mut runnable: Vec<(usize, Vec<String>, Guard)> = Vec::new();
    // A step on pacman's db skipped before the run still holds back the
    // later ones (#85); one that runs is guarded inside the script.
    let mut db_skipped = false;
    // What was skipped before the run, said on the console too, not only in
    // the log: a skipped step is never hidden (#85).
    let mut notes = String::new();
    for (i, step) in plan.steps.iter().enumerate() {
        steps.push(StepReport {
            source_id: step.source_id.clone(),
            label: step.label.clone(),
            targets: step.targets.len(),
            // Overwritten by the step's recorded exit code; a step with none
            // never started, because the run was cancelled before it.
            status: StepStatus::Skipped {
                reason: "cancelled".to_string(),
            },
        });
        let reason = match (step.pacman_db && db_skipped, skip_reason(step, tool)) {
            (true, _) => Some(executor::DB_NOT_FINISHED),
            (false, reason) => reason,
        };
        match reason {
            Some(reason) => {
                db_skipped |= step.pacman_db;
                log.line(&format!("{}: skipped — {reason}", step.label));
                notes.push_str(&format!(
                    "printf ':: %s skipped — %s\\n' {} {}\n",
                    sh_quote(&step.label),
                    sh_quote(reason)
                ));
                steps[i].status = StepStatus::Skipped {
                    reason: reason.to_string(),
                };
            }
            None => {
                let argv = executor::effective_command(step, tool);
                let guard = if step.kind == crate::model::ActionKind::Migrate {
                    Guard::Migration
                } else if step.pacman_db {
                    Guard::PacmanDb
                } else {
                    Guard::None
                };
                runnable.push((i, argv, guard));
            }
        }
    }

    let status_file = log
        .path()
        .with_extension(format!("status-{}", std::process::id()));
    let _ = std::fs::remove_file(&status_file);
    let lanes = if update.parallel {
        executor::background_lanes(&plan, tool)
    } else {
        Vec::new()
    };
    // For the automatic restarts: what this run adds to the log starts here.
    let from = format!(
        "export {}={}\n",
        executor::LOG_FROM,
        crate::scanner::pacman_log_mark()
    );
    let script = from
        + &notes
        + &session_script(
            &runnable,
            &lanes,
            plan.steps
                .partition_point(|s| s.kind == crate::model::ActionKind::PreHook)
                ..plan
                    .steps
                    .partition_point(|s| s.kind != crate::model::ActionKind::PostHook),
            executor::sudo::worth_priming(&plan, tool),
            update.loop_interval(),
            executor::sudo::lock_after(&plan, tool),
            &status_file,
        );
    tracing::info!(steps = runnable.len(), "executing update session (pty)");
    // The last pacman run is kept, whoever started it (#84).
    let recorder = runnable
        .iter()
        .find(|(_, argv, _)| is_pacman_transaction(argv))
        .and_then(|(_, argv, _)| {
            let dir = log_dir.or_else(|| crate::scanner::cache::cache_dir().ok())?;
            let log = crate::cli::history::PACMAN_LOG.into();
            Some(Recorder::new(dir, log, display_command(argv), size.1))
        });
    let mut last = (String::new(), Vec::new());
    let mut may_prime = executor::sudo::worth_priming(&plan, tool);
    let mut previous = None;
    let session = run_step(
        &["sh".to_string(), "-c".to_string(), script],
        size,
        recorder,
        &events,
        &input,
        &mut log,
        || {
            let status = std::fs::read_to_string(&status_file).unwrap_or_default();
            // Once the shell advances, no output or later status can re-arm sudo.
            may_prime &= status.is_empty() || status == "priming\n";
            let priming = may_prime && !status.is_empty();
            let tails = lanes
                .iter()
                .flatten()
                .filter_map(|&i| {
                    if !status.lines().any(|l| l == format!("{i} background")) {
                        return None;
                    }
                    Some((i, output_tail(&output_file(&status_file, i))?))
                })
                .collect::<Vec<_>>();
            if last.0 != status || last.1 != tails {
                last = (status.clone(), tails);
                let _ = events.send(ExecEvent::Status(last.0.clone(), last.1.clone()));
            }
            let exited = exited_steps(&status);
            if previous != Some(exited) {
                let _ = events.send(ExecEvent::Progress {
                    exited,
                    total: runnable.len(),
                });
                previous = Some(exited);
            }
            (
                foreground(&status).and_then(|index| plan.steps.get(index)),
                priming,
            )
        },
    );

    let mut recorded = std::fs::read_to_string(&status_file).unwrap_or_default();
    let _ = std::fs::remove_file(&status_file);
    for i in lanes.iter().flatten() {
        let _ = std::fs::remove_file(output_file(&status_file, *i));
        // Started, and the run ended under it: that is a failure, as it is
        // for the step ^C landed in.
        if recorded.lines().any(|l| l == format!("{i} background"))
            && !recorded.lines().filter_map(parse_status).any(|s| s.0 == *i)
        {
            recorded.push_str(&format!("{i} 130\n"));
        }
    }
    let interrupted = recorded.lines().any(|line| line == "interrupted");
    for line in recorded.lines() {
        if let Some(i) = line
            .strip_suffix(" running")
            .or_else(|| line.strip_suffix(" background"))
            .and_then(|s| s.parse::<usize>().ok())
            && let Some(step) = plan.steps.get(i)
        {
            log.line(&format!(
                "{}: running {}",
                step.label,
                display_command(&executor::effective_command(step, tool))
            ));
            continue;
        }
        let Some((i, code)) = parse_status(line) else {
            continue;
        };
        let Some(step) = steps.get_mut(i) else {
            continue;
        };
        step.status = if code.is_none() {
            log.line(&format!(
                "{}: skipped — {}",
                step.label,
                executor::DB_NOT_FINISHED
            ));
            StepStatus::Skipped {
                reason: executor::DB_NOT_FINISHED.to_string(),
            }
        } else if code == Some(0) {
            log.line(&format!("{}: completed, exit 0", step.label));
            StepStatus::Succeeded
        } else {
            let code = code.unwrap_or_default();
            log.line(&format!("{}: failed, exit {code}", step.label));
            tracing::error!(source = %step.source_id, code, "update step failed");
            StepStatus::Failed {
                detail: format!("exit {code}"),
            }
        };
    }

    let stopped = recorded.lines().find_map(|line| match line {
        "pre-failed" => Some("pre-hook failed"),
        "migration-failed" => Some("migration stopped at an earlier step"),
        _ => None,
    });
    // A run cut short (Ctrl-C) never reached the later steps; the ones on
    // pacman's db behind a step that did not succeed were held back (#85),
    // which is what retry needs to know.
    for i in 0..steps.len() {
        let never_started =
            matches!(&steps[i].status, StepStatus::Skipped { reason } if reason == "cancelled");
        let earlier = plan
            .steps
            .iter()
            .zip(steps.iter().map(|s| &s.status))
            .take(i);
        if let Some(reason) = stopped
            && matches!(steps[i].status, StepStatus::Skipped { .. })
        {
            log.line(&format!("{}: skipped — {reason}", steps[i].label));
            steps[i].status = StepStatus::Skipped {
                reason: reason.into(),
            };
        } else if never_started && executor::held_back(&plan.steps[i], earlier) {
            log.line(&format!(
                "{}: {} — {}",
                steps[i].label,
                if interrupted {
                    "not run — cancelled"
                } else {
                    "skipped"
                },
                executor::DB_NOT_FINISHED
            ));
            steps[i].status = StepStatus::Skipped {
                reason: executor::DB_NOT_FINISHED.to_string(),
            };
        } else if never_started {
            log.line(&format!("{}: not run — cancelled", steps[i].label));
        }
    }
    if let Err(err) = session {
        report_session_error(&mut log, &events, &err);
        return;
    }

    let report = ExecutionReport {
        steps,
        log_path: log.path().to_path_buf(),
    };
    let failed = report.failed();
    let executed = report.executed();
    log.line(&format!(
        "update session complete: {}",
        if executed == 0 {
            "nothing to execute".to_string()
        } else if failed == 0 {
            "all sources succeeded".to_string()
        } else {
            format!("{failed} of {executed} sources failed")
        }
    ));
    if let Some(line) = executor::ignored_line(&report, |id| update.ignores(id)) {
        log.line(&line);
    }
    let _ = events.send(ExecEvent::Done(report));
}

pub(super) const PRIME: &str = "sudo -v";
pub(super) const REFRESH: &str = "sudo -n -v";
pub(super) const LOCK: &str = "sudo -k";

/// The shell script for one run: optionally one `sudo -v` (and a keepalive
/// loop that dies with the script), then each step behind a `::` header,
/// appending `<index> <exit code>` to `status_file` as it finishes. A step on
/// pacman's db runs only while every earlier one exited 0; else it
/// prints why and records `<index> held` (#85, design §3).
///
/// Behind step `lock`, sudo is locked again and the loop ends.
///
/// `lanes` start once the pre-hooks (before `updates`) are through and are
/// waited for before the post-hooks (after it), their output held back until
/// then: it would land in the middle of pacman's. A background step records
/// `<index> background` as it starts. Each lane is a session of its own: with
/// the run's `/dev/tty` it could draw a question over the one that waits
/// there, and full auto would answer it (#27). So ^C and a hangup have to be
/// passed on.
fn session_script(
    steps: &[(usize, Vec<String>, Guard)],
    lanes: &[Vec<usize>],
    updates: std::ops::Range<usize>,
    prime: bool,
    keepalive: Option<std::time::Duration>,
    lock: Option<usize>,
    status_file: &std::path::Path,
) -> String {
    let file = sh_quote(&status_file.to_string_lossy());
    // Ctrl-C anywhere stops the run, not just the step it lands in; the step
    // it lands in is recorded as exit 130, so it reads as failed, not as
    // never started (#85).
    let mut script = format!(
        "f={file}; cur=\ntrap 'echo interrupted >> \"$f\"; [ -n \"$cur\" ] && echo \"$cur 130\" >> \"$f\"; exit 130' INT\ndb=0\n"
    );
    if prime {
        // No password, no run: a cancelled or failed prompt ends it here.
        script.push_str(&format!(
            "echo priming >> \"$f\"\n{PRIME} || exit 1\necho ready >> \"$f\" || exit 1\n"
        ));
        if let Some(every) = keepalive {
            script.push_str(&format!(
                // Not on INT: that would replace the trap above, and Ctrl-C
                // would carry on to the next step.
                "(while sleep {}; do {REFRESH}; done) >/dev/null 2>&1 & ka=$!\ntrap 'kill $ka 2>/dev/null' EXIT\ntrap 'exit 143' TERM\n",
                every.as_secs().max(1)
            ));
        }
    }
    let quoted = |argv: &[String]| -> String {
        let args: Vec<String> = argv.iter().map(|a| sh_quote(a)).collect();
        args.join(" ")
    };
    let (mut launch, mut join) = (String::new(), String::new());
    for lane in lanes {
        let mut body = String::new();
        for (i, argv, _) in lane.iter().filter_map(|i| steps.iter().find(|s| s.0 == *i)) {
            let shown = sh_quote(&display_command(argv));
            let output = sh_quote(&output_file(status_file, *i).to_string_lossy());
            launch.push_str(&format!("printf '\\033[1m:: %s &\\033[0m\\n' {shown}\n"));
            body.push_str(&format!(
                "echo \"{i} background\" >> {file}\n{} </dev/null >{output} 2>&1\necho \"{i} $?\" >> {file}\n",
                quoted(argv)
            ));
            join.push_str(&format!(
                "printf '\\n\\033[1m:: %s (ran in parallel)\\033[0m\\n' {shown}\ncat {output}\n"
            ));
        }
        launch.push_str(&format!(
            // Off the terminal: whoever asks for a password has it alone.
            "setsid sh -c {} >/dev/null 2>&1 & bg=\"$bg $!\"\n",
            sh_quote(&body)
        ));
    }
    if !lanes.is_empty() {
        launch.insert_str(
            0,
            "bg=\ntrap 'kill ${ka:-} 2>/dev/null; for p in $bg; do kill -- -$p $p 2>/dev/null; done' EXIT\ntrap 'exit 143' TERM\ntrap 'exit 129' HUP\n",
        );
        join.insert_str(
            0,
            "kill -0 $bg 2>/dev/null && printf ':: waiting for what runs in parallel\\n'\nwait $bg\nbg=\n",
        );
    }
    for (i, argv, guard) in steps {
        if *i >= updates.start {
            script.push_str(&std::mem::take(&mut launch));
        }
        if lanes.iter().flatten().any(|quiet| quiet == i) {
            continue;
        }
        if *i >= updates.end {
            script.push_str(&std::mem::take(&mut join));
        }
        let shown = sh_quote(&display_command(argv));
        let (record, end) = if is_pacman_transaction(argv) {
            (sh_quote(RECORD), sh_quote(RECORD_END))
        } else {
            Default::default()
        };
        let run = format!(
            "printf '\\033[1m:: %s\\033[0m\\n' {shown}\ncur={i}\necho \"{i} running\" >> {file}\nprintf %s {record}\n{}\nrc=$?\nprintf %s {end}\necho \"{i} $rc\" >> {file}\ncur=\n",
            quoted(argv)
        );
        if matches!(guard, Guard::PacmanDb) {
            script.push_str(&format!(
                "if [ \"$db\" = 0 ]; then\n{run}[ \"$rc\" = 0 ] || db=1\nelse\nprintf ':: %s skipped — %s\\n' {shown} {}\necho \"{i} held\" >> {file}\nfi\n",
                sh_quote(executor::DB_NOT_FINISHED)
            ));
        } else {
            script.push_str(&run);
            if matches!(guard, Guard::Migration) {
                script.push_str(
                    "[ \"$rc\" = 0 ] || { echo migration-failed >> \"$f\"; exit \"$rc\"; }\n",
                );
            } else if *i < updates.start {
                script
                    .push_str("[ \"$rc\" = 0 ] || { echo pre-failed >> \"$f\"; exit \"$rc\"; }\n");
            }
        }
        if lock == Some(*i) {
            script.push_str(&format!("kill ${{ka:-}} 2>/dev/null\n{LOCK}\n"));
        }
    }
    script + &launch + &join
}

/// Parallel output may be a large build log. Only sample its last screenful.
fn output_tail(path: &std::path::Path) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(4096))).ok()?;
    let mut bytes = Vec::new();
    file.take(4096).read_to_end(&mut bytes).ok()?;
    let mut parser = vt100::Parser::new(24, 160, 0);
    parser.process(&bytes);
    parser
        .screen()
        .contents()
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(str::to_owned)
}

fn echo_off(pty: &pty::Pty) -> bool {
    let Some(fd) = pty.master_fd() else {
        return false;
    };
    // SAFETY: the master stays open for the call. Read only on success.
    unsafe {
        let mut settings = std::mem::MaybeUninit::uninit();
        libc::tcgetattr(fd, settings.as_mut_ptr()) == 0
            && settings.assume_init().c_lflag & libc::ECHO == 0
    }
}

/// sudo asks again when a long build outlives it, or under an AUR helper. A
/// build can print the same words, so what counts is who reads the answer.
fn sudo_asks(pty: &pty::Pty) -> bool {
    pty.child.process_id().is_some_and(pty::sudo_waits)
}

/// Where background step `i` writes until the terminal is free.
fn output_file(status_file: &std::path::Path, i: usize) -> std::path::PathBuf {
    format!("{}.{i}", status_file.display()).into()
}

/// A foreground and a background step can exit in either order. A held
/// step never ran. Ignore a partial last write and duplicate interrupt records.
fn exited_steps(status: &str) -> usize {
    status
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .filter_map(parse_status)
        .filter_map(|(i, code)| code.map(|_| i))
        .collect::<std::collections::HashSet<_>>()
        .len()
}

/// The step that has the terminal: the last one said to be running, until
/// its exit code is there.
pub(super) fn foreground(status: &str) -> Option<usize> {
    let mut now = None;
    for line in status.lines() {
        if let Some(i) = line.strip_suffix(" running") {
            now = i.parse().ok();
        } else if parse_status(line).is_some_and(|(i, _)| Some(i) == now) {
            now = None;
        }
    }
    now
}

/// `<index> <exit code>` lines, as `session_script` writes them; `held` is
/// `None` (#85).
pub(super) fn parse_status(l: &str) -> Option<(usize, Option<i32>)> {
    let (i, code) = l.split_once(' ')?;
    let code = match code.trim() {
        "held" => None,
        code => Some(code.parse().ok()?),
    };
    Some((i.parse().ok()?, code))
}

fn report_session_error(log: &mut UpdateLog, events: &mpsc::Sender<ExecEvent>, error: &str) {
    let detail = error.escape_debug().to_string();
    log.line(&format!("update session failed: {detail}"));
    let _ = events.send(ExecEvent::Failed(detail));
}

/// Spawn one command on a fresh pty; pump its output bytes to `events` and
/// forwarded key bytes from `input` into it until it exits.
/// ponytail: pty size is fixed at spawn — a mid-run terminal resize keeps the
/// old wrap width. Resize plumbing is the upgrade path if it ever bites.
/// `current` is the step running now, from the status file.
fn run_step<'a>(
    argv: &[String],
    (rows, cols): (u16, u16),
    recorder: Option<Recorder>,
    events: &mpsc::Sender<ExecEvent>,
    input: &mpsc::Receiver<Input>,
    log: &mut UpdateLog,
    mut current: impl FnMut() -> (Option<&'a ActionStep>, bool),
) -> Result<(), String> {
    let mut pty = pty::spawn(argv, rows, cols).map_err(|err| format!("launch failed: {err:#}"))?;
    let reader = std::mem::replace(&mut pty.reader, Box::new(std::io::empty()));
    let done = Arc::new(AtomicBool::new(false));
    let pump = spawn_pump(
        reader,
        pty.master_fd(),
        done.clone(),
        recorder,
        events.clone(),
    );

    // Drain forwarded keys into the pty while the child runs.
    let mut previous = None;
    let mut password = false;
    let (mut looked, mut asks) = (Instant::now(), false);
    let status = loop {
        let (step, priming) = current();
        let ready = if priming || !echo_off(&pty) {
            priming && echo_off(&pty)
        } else {
            // Looking through every process, so not on every turn.
            if looked.elapsed() > std::time::Duration::from_millis(300) {
                (looked, asks) = (Instant::now(), sudo_asks(&pty));
            }
            asks
        };
        if ready != password {
            password = ready;
            let _ = events.send(ExecEvent::Prime(ready));
        }
        if let Some(step) = step
            && previous != Some(&step.label)
        {
            let _ = events.send(ExecEvent::Step(step.label.clone()));
            previous = Some(&step.label);
        }
        match pty.child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(err) => break Err(err),
        }
        match input.recv_timeout(std::time::Duration::from_millis(60)) {
            Ok(typed) => {
                let bytes = match typed {
                    Input::Keys(bytes) => bytes,
                    Input::Proceed(bytes) => {
                        if !current()
                            .0
                            .is_some_and(|s| is_pacman_transaction(&s.command))
                        {
                            continue;
                        }
                        bytes
                    }
                    Input::Secret(bytes) => {
                        if !echo_off(&pty) || !(current().1 || sudo_asks(&pty)) {
                            continue;
                        }
                        bytes
                    }
                    Input::Yes(asker) => {
                        let pid = pty.child.process_id();
                        // Hooks share the session: their questions are not ours.
                        let ours = current().0.is_some_and(|step| step.pacman_db);
                        if !ours || !pid.is_some_and(|pid| full_auto::may_answer(pid, asker)) {
                            let _ = events.send(ExecEvent::Unanswered);
                            continue;
                        }
                        log.line(&full_auto::log_line(asker));
                        pty::Typed(full_auto::YES.to_vec())
                    }
                };
                if let Some(w) = &mut pty.writer {
                    let _ = w.write_all(&bytes.0);
                    let _ = w.flush();
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break pty.child.wait().map_err(std::io::Error::other);
            }
        }
    };
    // Before the pty closes: the pump watches its descriptor.
    done.store(true, Ordering::Relaxed);
    let _ = pump.join();
    drop(pty.close());

    // The status file distinguishes individual command failures from Ctrl-C.
    status
        .map(|_| ())
        .map_err(|err| format!("wait failed: {err}"))
}

/// How long to go on reading once the command itself has ended.
const DRAIN: Duration = Duration::from_secs(1);

/// Until the pty ends, or until it is quiet after `done`: a service that a
/// command left behind keeps the pty open for as long as it lives.
fn spawn_pump(
    mut reader: Box<dyn Read + Send>,
    fd: Option<std::os::fd::RawFd>,
    done: Arc<AtomicBool>,
    mut recorder: Option<Recorder>,
    events: mpsc::Sender<ExecEvent>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let mut deadline = None;
        loop {
            let over = done.load(Ordering::Relaxed);
            let ready = fd.is_none_or(|fd| pty::readable(fd, 50));
            if over {
                let end = *deadline.get_or_insert_with(|| Instant::now() + DRAIN);
                if !ready || Instant::now() > end {
                    break;
                }
            } else if !ready {
                continue;
            }
            match reader.read(&mut buf) {
                // 0 = EOF; Err = pty closed (EIO on Linux) — both are done.
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Some(recorder) = &mut recorder {
                        recorder.feed(&buf[..n], |bytes| {
                            let _ = events.send(ExecEvent::Pacman(bytes.to_vec()));
                        });
                    }
                    if events.send(ExecEvent::Bytes(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
        if let Some(recorder) = &mut recorder {
            recorder.finish();
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::model::{ActionKind, SourceId};

    fn plan_for(script: &str) -> ActionPlan {
        ActionPlan {
            steps: vec![ActionStep {
                label: "flatpak".to_string(),
                source_id: SourceId::flatpak(),
                kind: ActionKind::Update,
                targets: vec!["x".to_string()],
                command: vec!["sh".to_string(), "-c".to_string(), script.to_string()],
                privileged: false,
                interactive: true,
                pacman_db: false,
                after: None,
            }],
        }
    }

    fn drain(session: &ExecSession, answer: Option<(&str, &[u8])>) -> (String, ExecutionReport) {
        let mut text = String::new();
        let mut answered = false;
        loop {
            match session
                .events
                .recv_timeout(std::time::Duration::from_secs(10))
            {
                Ok(
                    ExecEvent::Prime(_)
                    | ExecEvent::Pacman(..)
                    | ExecEvent::Status(..)
                    | ExecEvent::Step(_)
                    | ExecEvent::Progress { .. }
                    | ExecEvent::Unanswered,
                ) => {
                    continue;
                }
                Ok(ExecEvent::Bytes(bytes)) => {
                    text.push_str(&String::from_utf8_lossy(&bytes));
                    if let Some((trigger, reply)) = answer
                        && !answered
                        && text.contains(trigger)
                    {
                        session.forward(reply.to_vec());
                        answered = true;
                    }
                }
                Ok(ExecEvent::Done(report)) => return (text, report),
                Ok(ExecEvent::Failed(err)) => panic!("session failed: {err}"),
                Err(err) => panic!("timed out: {err}; output so far: {text:?}"),
            }
        }
    }

    /// A service a command left behind holds the pty for as long as it lives.
    #[test]
    fn a_left_behind_process_does_not_hold_the_run() {
        let started = Instant::now();
        let dir = std::env::temp_dir().join(format!("paclens-exec-left-{}", std::process::id()));
        let session = start(
            plan_for("echo before; sleep 6 & echo after"),
            None,
            (24, 80),
            Some(dir.clone()),
            Default::default(),
        );
        let (text, report) = drain(&session, None);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(report.succeeded(), 1);
        assert!(text.contains("before") && text.contains("after"), "{text}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// The keepalive must not fire for a run that never escalates — a plan of
    /// flatpak steps asks for no password, so priming one would be a prompt
    /// the run does not need (#24). The privileged path is not exercised here
    /// on purpose: it would ask the machine running the tests for a password.
    #[test]
    fn an_unprivileged_plan_is_never_primed() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-noprime-{}", std::process::id()));
        let session = start(
            plan_for("echo done"),
            Some("sudo".to_string()),
            (24, 80),
            Some(dir.clone()),
            crate::config::schema::Update {
                sudo_loop: true,
                ..Default::default()
            },
        );
        let (text, report) = drain(&session, None);
        assert!(
            !text.contains("sudo -v"),
            "primed a run with nothing privileged in it:\n{text}"
        );
        assert_eq!(report.succeeded(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_never_copies_after_a_failed_backup() {
        let dir = std::env::temp_dir().join(format!("paclens-migrate-stop-{}", std::process::id()));
        let mut plan = plan_for("exit 1");
        plan.steps.extend(plan_for("echo unexpected-copy").steps);
        for step in &mut plan.steps {
            step.kind = ActionKind::Migrate;
            step.interactive = false;
        }
        let session = start(
            plan,
            None,
            (24, 80),
            Some(dir.clone()),
            crate::config::schema::Update {
                parallel: true,
                ..Default::default()
            },
        );
        let (text, report) = drain(&session, None);
        assert_eq!((report.failed(), report.skipped()), (1, 1));
        assert!(!text.contains("unexpected-copy"), "{text}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_step_knows_where_the_log_was_when_the_run_began() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-from-{}", std::process::id()));
        let session = start(
            plan_for("echo from=$PACLENS_LOG_FROM."),
            None,
            (24, 80),
            Some(dir.clone()),
            Default::default(),
        );
        let (text, _) = drain(&session, None);
        let from = format!("from={}.", crate::scanner::pacman_log_mark());
        assert!(text.contains(&from), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quoting_survives_spaces_and_single_quotes() {
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn displayed_command_preserves_argument_boundaries() {
        let args = ["printf", "%s", "it's two words", "", "$HOME"].map(String::from);
        let shown = display_command(&args);
        assert_eq!(shown, r"printf %s 'it'\''s two words' '' '$HOME'");
        let script = session_script(
            &[(0, args.to_vec(), Guard::None)],
            &[],
            0..9,
            false,
            None,
            None,
            std::path::Path::new("/tmp/s"),
        );
        assert!(script.contains(&sh_quote(&shown)));
    }

    #[test]
    fn displayed_controls_stay_on_one_line_and_round_trip_in_bash() {
        let args = ["line1\nline2", "\t\r\x01F\x7f\\'", "é\u{85}", "", r"\n"].map(String::from);
        let shown = display_command(&args);
        assert!(!shown.chars().any(char::is_control));
        assert!(shown.starts_with(r"$'line1\nline2' $'\t\r\x01F\x7F\\\''"));
        let result = std::process::Command::new("/bin/bash")
            .env_clear()
            .args(["-c", &format!(r"printf '%s\0' {shown}")])
            .output()
            .unwrap();
        assert!(result.status.success());
        assert_eq!(result.stdout, format!("{}\0", args.join("\0")).as_bytes());
    }

    #[test]
    fn statuses_parse_and_garbage_is_skipped() {
        assert_eq!(
            "0 running\n0 0\n1 2\nnope\n2 held\n3 x\n"
                .lines()
                .filter_map(parse_status)
                .collect::<Vec<_>>(),
            vec![(0, Some(0)), (1, Some(2)), (2, None)]
        );
    }

    /// Two lanes and a foreground step that each need another one alive, then
    /// everything they held back, then the post-hook.
    #[test]
    fn quiet_steps_run_beside_the_foreground_and_report_after_it() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-lanes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let meet = |mine: &str, theirs: &str| {
            let d = dir.display();
            format!(
                "touch {d}/{mine}; until [ -e {d}/{theirs} ]; do sleep 0.02; done; echo out-{mine}"
            )
        };
        let step = |label: &str, script: String, quiet: bool| {
            let mut step = plan_for(&script).steps.remove(0);
            step.label = label.into();
            step.source_id = SourceId(label.into());
            step.interactive = !quiet;
            step
        };
        let rust = format!(
            "sleep 0.2; echo out-rust; touch {}/rust; exit 3",
            dir.display()
        );
        let mut cargo = step(
            "cargo",
            format!("[ -e {}/rust ] && echo out-cargo", dir.display()),
            true,
        );
        cargo.after = Some(SourceId::rustup());
        let mut post = step("post-hook", "echo out-post".into(), false);
        post.kind = ActionKind::PostHook;
        let plan = ActionPlan {
            steps: vec![
                step("pacman", meet("fg", "bg"), false),
                cargo,
                step("rustup", rust, true),
                step("flatpak", meet("bg", "fg"), true),
                post,
            ],
        };
        let update = crate::config::schema::Update {
            parallel: true,
            ..Default::default()
        };
        let logs = dir.join("logs");
        let session = start(plan, None, (24, 200), Some(logs.clone()), update);
        let (text, report) = drain(&session, None);
        let at = |what: &str| {
            text.find(&format!("\n{what}"))
                .unwrap_or_else(|| panic!("{what}: {text}"))
        };
        assert!(
            at("out-fg") < at("out-cargo") && at("out-cargo") < at("out-post"),
            "{text}"
        );
        assert!(
            at("out-rust") < at("out-post") && at("out-bg") < at("out-post"),
            "{text}"
        );
        let ok: Vec<bool> = report
            .steps
            .iter()
            .map(|s| s.status == StepStatus::Succeeded)
            .collect();
        assert_eq!(ok, [true, true, false, true, true], "{:?}", report.steps);
        let left = std::fs::read_dir(&logs).unwrap().count();
        assert_eq!(left, 1, "only the log stays");
        let log = std::fs::read_to_string(report.log_path).unwrap();
        assert!(
            log.contains("flatpak: running") && log.contains("rustup: failed, exit 3"),
            "{log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// It could draw pacman's question over another one (#27).
    #[test]
    fn a_background_step_cannot_reach_the_terminal() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-notty-{}", std::process::id()));
        for quiet in [true, false] {
            let mut plan = plan_for("(echo DRAWN >/dev/tty) 2>/dev/null || echo no terminal");
            plan.steps[0].interactive = !quiet;
            let update = crate::config::schema::Update {
                parallel: true,
                ..Default::default()
            };
            let session = start(plan, None, (24, 200), Some(dir.clone()), update);
            let (text, report) = drain(&session, None);
            assert_eq!(report.succeeded(), 1, "{text}");
            assert_eq!(text.contains("\nDRAWN"), !quiet, "{text}");
            assert_eq!(text.contains("\nno terminal"), quiet, "{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ctrl_c_fails_a_step_still_running_in_the_background() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-bgint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let alive = dir.join("alive");
        let script = format!("touch {a}; sleep 1; touch {a}-still", a = alive.display());
        let mut plan = plan_for(&script);
        plan.steps[0].interactive = false;
        let mut fg = plan_for(&format!(
            "until [ -e {} ]; do sleep 0.02; done; kill -INT $PPID",
            alive.display()
        ));
        fg.steps[0].label = "pacman".into();
        plan.steps.append(&mut fg.steps);
        let update = crate::config::schema::Update {
            parallel: true,
            ..Default::default()
        };
        let session = start(plan, None, (24, 80), Some(dir.join("logs")), update);
        let (_, report) = drain(&session, None);
        for step in &report.steps {
            assert!(
                matches!(&step.status, StepStatus::Failed { detail } if detail == "exit 130"),
                "{:?}",
                report.steps
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(1200));
        assert!(!dir.join("alive-still").exists(), "it outlived the run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_counts_distinct_exits_including_failures() {
        assert_eq!(exited_steps("0 running\n2 background\n2 1\n3 held\n0 0"), 1);
        assert_eq!(exited_steps("2 1\n0 0\n0 130\ninterrupted\n"), 2);
    }

    #[test]
    fn the_foreground_step_is_the_one_without_an_exit_code() {
        assert_eq!(foreground("0 running\n1 background\n1 0\n"), Some(0));
        assert_eq!(foreground("0 running\n0 0\n1 background\n"), None);
        assert_eq!(foreground("0 running\n0 0\n2 running\n"), Some(2));
    }

    #[test]
    fn the_script_primes_once_and_records_every_step() {
        let script = session_script(
            &[
                (
                    0,
                    vec!["sudo".into(), "pacman".into(), "-Syu".into()],
                    Guard::PacmanDb,
                ),
                (2, vec!["paru".into(), "-Syu".into()], Guard::PacmanDb),
            ],
            &[],
            0..9,
            true,
            None,
            None,
            std::path::Path::new("/tmp/s"),
        );
        assert_eq!(script.matches("sudo -v").count(), 1, "{script}");
        assert!(
            script.contains("sudo -v || exit 1"),
            "a cancelled prompt must stop the run"
        );
        assert!(script.contains("exit 130' INT"), "{script}");
        assert!(script.contains("echo \"0 $rc\" >> '/tmp/s'"), "{script}");
        assert!(script.contains("echo \"2 $rc\" >> '/tmp/s'"), "{script}");
    }

    #[test]
    fn a_build_after_the_last_sudo_step_finds_sudo_locked() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let said = |word: &str| vec!["echo".to_string(), word.to_string()];
        let script = session_script(
            &[
                (0, said("pacman"), Guard::PacmanDb),
                (1, said("cargo"), Guard::None),
            ],
            &[],
            0..2,
            true,
            Some(std::time::Duration::from_secs(60)),
            Some(0),
            &dir.join("status"),
        );
        let out = std::process::Command::new("sh")
            .args(["-c", &format!("sudo() {{ echo \"sudo $*\"; }}\n{script}")])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let order: Vec<&str> = text.lines().filter(|l| !l.contains("::")).collect();
        assert_eq!(order, ["sudo -v", "pacman", "sudo -k", "cargo"], "{text}");
        assert!(out.stderr.is_empty(), "{out:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_keepalive_leaves_ctrl_c_stopping_the_run() {
        let script = session_script(
            &[(0, vec!["true".into()], Guard::None)],
            &[],
            0..9,
            true,
            Some(std::time::Duration::from_secs(60)),
            None,
            std::path::Path::new("/tmp/s"),
        );
        assert!(script.contains("while sleep 60; do sudo -n -v"));
        assert_eq!(
            script.matches(" INT").count(),
            1,
            "INT trap replaced:\n{script}"
        );
        assert!(script.contains("exit 130' INT"), "{script}");
    }

    /// The bug this pins: each step got a fresh pty, and sudo caches a
    /// password per terminal session, so pacman and paru each asked again.
    /// Every step now shares one terminal.
    #[test]
    fn interrupt_logs_only_the_started_pre_hook_or_package() {
        for pre in [true, false] {
            let dir =
                std::env::temp_dir().join(format!("paclens-cancel-{pre}-{}", std::process::id()));
            let mut plan = plan_for("kill -INT $PPID");
            let mut later = plan_for("echo NEVER").steps.remove(0);
            later.label = "later".into();
            later.pacman_db = true;
            plan.steps.push(later);
            if pre {
                plan.steps[0].kind = ActionKind::PreHook;
            } else {
                plan.steps[0].pacman_db = true;
            }
            let session = start(plan, None, (24, 80), Some(dir.clone()), Default::default());
            let (_, report) = drain(&session, None);
            let log = std::fs::read_to_string(report.log_path).unwrap();
            assert!(
                log.contains("running sh -c")
                    && !log.contains("later: running")
                    && log.contains("later: not run — cancelled"),
                "{log}"
            );
            // An interrupted database step still holds the next one for retry (#85).
            let expected = if pre {
                "cancelled"
            } else {
                executor::DB_NOT_FINISHED
            };
            assert!(
                matches!(&report.steps[1].status,StepStatus::Skipped{reason} if reason==expected)
            );
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_step_that_never_started_reads_as_cancelled() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-cancel-{}", std::process::id()));
        // The first step ends the shell, the way a refused sudo prompt does.
        let mut plan = plan_for("kill -INT $PPID; sleep 1");
        let mut second = plan.steps[0].clone();
        second.command = vec!["sh".into(), "-c".into(), "echo SECOND-RAN".into()];
        plan.steps.push(second);
        let session = start(plan, None, (24, 80), Some(dir.clone()), Default::default());
        let (text, report) = drain(&session, None);
        assert!(!text.contains("SECOND-RAN"), "the run carried on:\n{text}");
        assert!(
            matches!(&report.steps[1].status, StepStatus::Skipped { reason } if reason == "cancelled"),
            "{:?}",
            report.steps[1].status
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_step_runs_on_the_same_terminal() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-onetty-{}", std::process::id()));
        let mut plan = plan_for("tty");
        let mut second = plan.steps[0].clone();
        second.label = "second".to_string();
        plan.steps.push(second);
        let session = start(plan, None, (24, 80), Some(dir.clone()), Default::default());
        let (text, report) = drain(&session, None);
        assert_eq!(report.succeeded(), 2, "{text}");
        // The device name alone: the next step's header can land on the
        // same line as `tty`'s output when steps follow fast.
        let ttys: Vec<String> = text
            .match_indices("/dev/pts/")
            .map(|(i, _)| {
                text[i..]
                    .chars()
                    .take_while(|c| *c == '/' || c.is_ascii_alphanumeric())
                    .collect()
            })
            .collect();
        assert_eq!(ttys.len(), 2, "{text}");
        assert_eq!(ttys[0], ttys[1], "two terminals:\n{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End-to-end through a real pty: `sh` echoes, reads forwarded input
    /// (which the pty echoes back — a real terminal), and exits 0.
    #[test]
    fn session_streams_pty_output_and_forwards_keys() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-tui-{}", std::process::id()));
        let session = start(
            plan_for("echo hello; read answer; echo got:$answer"),
            None,
            (24, 80),
            Some(dir.clone()),
            Default::default(),
        );
        let (text, report) = drain(&session, Some(("hello", b"world\r")));
        assert!(text.contains("hello"), "{text:?}");
        assert!(text.contains("got:world"), "{text:?}");
        assert_eq!(report.succeeded(), 1);
        let log = std::fs::read_to_string(&report.log_path).unwrap();
        assert!(log.contains("running sh -c"), "{log}");
        assert!(!log.contains("(0 packages)"), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commands_see_a_real_terminal() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-tty-{}", std::process::id()));
        let session = start(
            plan_for("if [ -t 0 ] && [ -t 1 ]; then echo IS_A_TTY; fi"),
            None,
            (24, 80),
            Some(dir.clone()),
            Default::default(),
        );
        let (text, report) = drain(&session, None);
        assert!(text.contains("IS_A_TTY"), "{text:?}");
        assert_eq!(report.succeeded(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_ignored_failure_is_marked_in_the_log() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-ignore-{}", std::process::id()));
        let update = crate::config::schema::Update {
            ignore_failures: vec!["flatpak".to_string()],
            ..Default::default()
        };
        let session = start(
            plan_for("exit 3"),
            None,
            (24, 80),
            Some(dir.clone()),
            update,
        );
        let (_, report) = drain(&session, None);
        assert_eq!(report.failed(), 1, "the failure itself is still reported");
        let log = std::fs::read_to_string(&report.log_path).unwrap();
        assert!(log.contains("flatpak: failed, exit 3"), "{log}");
        assert!(
            log.contains(
                "ignored by update.ignore_failures, not counted against the run — flatpak"
            ),
            "{log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The question on the screen is not enough: `sh` is not pacman.
    #[test]
    fn a_question_from_another_program_is_left_to_the_user() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-yes-{}", std::process::id()));
        let mut plan = plan_for("read -r a; echo \"got <$a>\"");
        plan.steps[0].pacman_db = true;
        let session = start(plan, None, (24, 80), Some(dir.clone()), Default::default());
        session.say_yes("pacman");
        let wait = std::time::Duration::from_secs(10);
        while !matches!(
            session.events.recv_timeout(wait).unwrap(),
            ExecEvent::Unanswered
        ) {}
        session.forward(b"mine\r".to_vec());
        let (text, report) = drain(&session, None);
        assert!(text.contains("got <mine>"), "{text}");
        let log = std::fs::read_to_string(report.log_path).unwrap();
        assert!(!log.contains("answered"), "{log}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn session_errors_reach_the_console_and_log() {
        let dir =
            std::env::temp_dir().join(format!("paclens-session-errors-{}", std::process::id()));
        let mut log = UpdateLog::open_in(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let launch = run_step(
            &["/proc/self/missing-paclens-shell".into()],
            (24, 80),
            None,
            &tx,
            &mpsc::channel().1,
            &mut log,
            || (None, false),
        )
        .unwrap_err();
        assert!(launch.contains("launch failed"));
        for err in [launch, "wait failed: no child".into()] {
            report_session_error(&mut log, &tx, &err);
            let err = err.escape_debug().to_string();
            assert!(matches!(rx.recv().unwrap(),ExecEvent::Failed(s) if s==err));
            assert!(std::fs::read_to_string(log.path()).unwrap().contains(&err));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pre_hook_failure_stops_the_pty_script() {
        let dir = std::env::temp_dir().join(format!("paclens-pty-hooks-{}", std::process::id()));
        let update = crate::config::schema::Update {
            pre_commands: vec!["exit 7".into()],
            post_commands: vec!["echo POST".into()],
            ..Default::default()
        };
        let plan = crate::planner::with_hooks(plan_for("echo WORK"), &update, None);
        let session = start(plan, None, (24, 80), Some(dir.clone()), update);
        let (text, report) = drain(&session, None);
        assert_eq!(report.executed(), 1);
        assert_eq!(report.failed(), 1);
        assert!(
            report.steps[1..].iter().all(
                |s| matches!(&s.status,StepStatus::Skipped{reason} if reason=="pre-hook failed")
            )
        );
        assert!(!text.contains("WORK") && !text.contains("POST"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failing_step_reports_its_exit_code() {
        let dir = std::env::temp_dir().join(format!("paclens-exec-fail-{}", std::process::id()));
        let session = start(
            plan_for("exit 3"),
            None,
            (24, 80),
            Some(dir.clone()),
            Default::default(),
        );
        let (_, report) = drain(&session, None);
        assert_eq!(report.failed(), 1);
        assert_eq!(
            report.steps[0].status,
            StepStatus::Failed {
                detail: "exit 3".to_string()
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// pacman (a db step running `pacman`), flatpak, then paru (a db step).
    fn db_plan(pacman: &str) -> ActionPlan {
        let mut plan = plan_for(pacman);
        plan.steps[0].label = "pacman".to_string();
        plan.steps[0].source_id = SourceId::pacman();
        plan.steps[0].pacman_db = true;
        let mut flatpak = plan_for("echo FLATPAK-RAN").steps.remove(0);
        flatpak.label = "flatpak".to_string();
        let mut aur = plan_for("echo AUR-$((40+2))").steps.remove(0);
        aur.label = "aur".to_string();
        aur.source_id = SourceId::aur();
        aur.pacman_db = true;
        plan.steps.push(flatpak);
        plan.steps.push(aur);
        plan
    }

    fn run_db_plan(
        tag: &str,
        plan: ActionPlan,
        tool: Option<&str>,
    ) -> (String, ExecutionReport, String) {
        let dir = std::env::temp_dir().join(format!("paclens-exec-{tag}-{}", std::process::id()));
        let session = start(
            plan,
            tool.map(str::to_string),
            (24, 200),
            Some(dir.clone()),
            Default::default(),
        );
        let (text, report) = drain(&session, None);
        let log = std::fs::read_to_string(&report.log_path).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        (text, report, log)
    }

    fn held(status: &StepStatus) -> bool {
        matches!(status, StepStatus::Skipped { reason } if reason == executor::DB_NOT_FINISHED)
    }

    #[test]
    fn a_failed_pacman_step_never_reaches_the_aur_command() {
        let (text, report, log) = run_db_plan("held", db_plan("exit 1"), None);
        assert!(!text.contains("AUR-42"), "paru ran:\n{text}");
        assert!(
            text.contains("FLATPAK-RAN"),
            "flatpak must still run:\n{text}"
        );
        assert!(
            text.contains(executor::DB_NOT_FINISHED),
            "reason not shown:\n{text}"
        );
        assert!(
            held(&report.steps[2].status),
            "{:?}",
            report.steps[2].status
        );
        assert_eq!(report.fatal(|_| false), 1);
        assert!(
            log.contains(&format!("aur: skipped — {}", executor::DB_NOT_FINISHED)),
            "{log}"
        );
    }

    #[test]
    fn a_succeeded_pacman_step_lets_the_aur_command_run() {
        let (text, report, _) = run_db_plan("ok", db_plan("true"), None);
        assert!(text.contains("AUR-42"), "{text}");
        assert_eq!(report.succeeded(), 3, "{:?}", report.steps);
    }

    #[test]
    fn a_pacman_step_skipped_before_the_run_holds_the_aur_command() {
        let mut plan = db_plan("true");
        plan.steps[0].privileged = true; // no tool → skipped before the script
        let (text, report, _) = run_db_plan("notool", plan, None);
        assert!(!text.contains("AUR-42"), "{text}");
        assert!(
            text.contains(&format!(":: aur skipped — {}", executor::DB_NOT_FINISHED)),
            "reason not on the console:\n{text}"
        );
        assert!(
            held(&report.steps[2].status),
            "{:?}",
            report.steps[2].status
        );
    }

    #[test]
    fn ctrl_c_in_pacman_stops_before_the_aur_command() {
        let (text, report, _) = run_db_plan("int", db_plan("kill -INT $PPID; sleep 1"), None);
        assert!(!text.contains("AUR-42"), "{text}");
        assert_eq!(
            report.steps[0].status,
            StepStatus::Failed {
                detail: "exit 130".to_string()
            },
            "the interrupted step ran; it must not read as never started"
        );
        assert!(
            held(&report.steps[2].status),
            "{:?}",
            report.steps[2].status
        );
    }
}
