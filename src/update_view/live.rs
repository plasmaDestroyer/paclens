//! The live view's run plumbing (#81): which steps get the view, and the
//! last-run transcript it leaves behind.
//!
//! The transcript is written in `script(1)`'s format — a `.out` with a
//! `Script started on …` header and a `.timing` of `<delta> <len>` lines — the
//! same shape as the fixture in `tests/fixtures/pacman-run`, so
//! `examples/replay` plays the last real run. Last run only, mode 0600,
//! replaced each time.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::terminal;

use crate::cli::history::{TAIL_BYTES, read_tail};
use crate::cli::style::Styles;
use crate::executor::pty::{exit_code, mute_eof, reap, signal, spawn, spawn_shared};
use crate::executor::sudo::{self, KNOWN};
use crate::executor::{InteractiveRunner, StepRunner, UpdateLog, full_auto};
use crate::providers::aur::AurHelper;
use crate::tui::input::encode_key;

use super::log_line::{LineBuffer, LogEvent, classify_log};
use super::medians::hook_medians;
use super::model::Run;
use super::region::{CursorGuard, Painter};
use super::render::closing;
use super::screen::Settler;
use super::screen_line::{answering, may_be_question, question_rows};

/// The last run's raw pty output, `script(1)` style.
pub const TRANSCRIPT: &str = "pacman-last.out";
/// The `<delta> <len>` timing lines matching [`TRANSCRIPT`].
pub const TRANSCRIPT_TIMING: &str = "pacman-last.timing";
/// The pacman.log lines this run produced.
pub const TRANSCRIPT_LOG: &str = "pacman-last.log";

/// Does this step run a pacman transaction? An escalation tool in front
/// (`sudo pacman …`) is skipped; anything else (`paru`, `flatpak`) is not
/// pacman, whoever runs it.
pub fn is_pacman_transaction(argv: &[String]) -> bool {
    let mut rest = argv.iter();
    let mut program = rest.next();
    if program.is_some_and(|p| KNOWN.contains(&p.as_str())) {
        program = rest.next();
    }
    program.is_some_and(|p| p == "pacman")
}

pub struct ViewOptions {
    pub styles: Styles,
    /// stdout is a TTY: draw the live region. Otherwise print settled lines.
    pub live: bool,
    /// stdin is a TTY: raw mode and key polling only then — crossterm fails
    /// with "Failed to initialize input reader" without one.
    pub keys: bool,
    /// name → version from the scan cache; empty if there is none.
    pub installed: HashMap<String, String>,
    /// pacman.log.
    pub log: PathBuf,
    /// Where it ended before the run, for [`crate::executor::LOG_FROM`].
    pub log_from: String,
    pub transcript_dir: Option<PathBuf>,
    /// `sudo -v` was done on our terminal before the run (`update`): a
    /// `sudo` step shares our session so it finds that timestamp, and the
    /// run asks for one password, not two (#82).
    pub primed: bool,
    /// Full auto is on (#27): the `--auto-session` file that says which kind
    /// of step runs. pacman's routine question is answered here.
    pub auto: Option<PathBuf>,
}

/// Runs pacman transactions under the live view, every other step as the
/// plain terminal runner does.
pub struct ViewRunner {
    pub opts: ViewOptions,
}

impl StepRunner for ViewRunner {
    fn run(&self, argv: &[String]) -> anyhow::Result<Option<i32>> {
        let pacman = is_pacman_transaction(argv);
        if let Some(file) = &self.opts.auto {
            full_auto::stop_if_interrupted();
            let helper = argv.first().is_some_and(|p| AurHelper::parse(p).is_some());
            if pacman || helper {
                println!("{}", self.opts.styles.warn("full auto on"));
                let kind = if pacman {
                    full_auto::VIEW
                } else {
                    full_auto::HELPER
                };
                let _ = fs::write(file, kind);
            }
        }
        let result = if pacman {
            let result = run(argv, &self.opts, &mut io::stdout());
            full_auto::pass_on_interrupt();
            result
        } else {
            let from = (crate::executor::LOG_FROM, self.opts.log_from.clone());
            crate::executor::run_attached(argv, Some(from), false)
        };
        if let Some(file) = &self.opts.auto {
            let _ = fs::remove_file(file);
            full_auto::stop_if_interrupted();
        }
        result
    }

    /// Never a pacman step or the helper: those need sudo.
    fn run_locked(&self, argv: &[String]) -> anyhow::Result<Option<i32>> {
        full_auto::stop_if_interrupted();
        let from = (crate::executor::LOG_FROM, self.opts.log_from.clone());
        let result = crate::executor::run_attached(argv, Some(from), true);
        full_auto::stop_if_interrupted();
        result
    }

    fn run_captured(&self, argv: &[String]) -> anyhow::Result<(Option<i32>, String)> {
        InteractiveRunner.run_captured(argv)
    }

    /// The view's own title names the command.
    fn announces(&self, argv: &[String]) -> bool {
        !is_pacman_transaction(argv)
    }
}

const TICK: Duration = Duration::from_millis(50);
/// An unfinished line and no output for this long: pacman waits for an
/// answer.
const IDLE: Duration = Duration::from_millis(300);
/// How long keys typed at no question keep full auto from answering the next.
const TYPED_AHEAD: Duration = Duration::from_secs(2);

/// Raw mode for as long as it lives — restored on every return path and on
/// unwinding.
pub(crate) struct RawGuard;

impl RawGuard {
    pub(crate) fn new() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

/// pacman.log from where it ended when the run started.
pub(crate) struct LogTail {
    file: Option<File>,
    lines: LineBuffer,
}

impl LogTail {
    pub(crate) fn open(path: &Path) -> Self {
        let file = File::open(path).ok().and_then(|mut f| {
            f.seek(SeekFrom::End(0)).ok()?;
            Some(f)
        });
        Self {
            file,
            lines: LineBuffer::new(),
        }
    }

    /// The packages the log names since the last read. `None`: no log to tell.
    pub(crate) fn packages(&mut self) -> Option<HashSet<String>> {
        self.file.as_ref()?;
        let name = |line: String| match classify_log(&line)?.1 {
            LogEvent::Package(p) => Some(p.name),
            _ => None,
        };
        Some(self.read().into_iter().filter_map(name).collect())
    }

    fn read(&mut self) -> Vec<String> {
        let mut buf = Vec::new();
        if let Some(f) = &mut self.file {
            let _ = f.read_to_end(&mut buf);
        }
        self.lines.push(&buf)
    }
}

/// Run `argv` on a pty under the live view and return its exit code (`None`
/// for a signal). The child sees a real terminal the size of ours; keys go
/// to it unchanged, Ctrl-C included.
pub fn run(
    argv: &[String],
    opts: &ViewOptions,
    out: &mut (impl Write + Send),
) -> anyhow::Result<Option<i32>> {
    let mut log = LogTail::open(&opts.log);
    let medians = read_tail(&opts.log, TAIL_BYTES)
        .map(|t| hook_medians(&t))
        .unwrap_or_default();
    let (cols, rows) = terminal::size().unwrap_or((80, 24));
    let shared = shares(opts.primed, argv, sudo::refresh);
    let argv = &if shared {
        never_ask(argv)
    } else {
        argv.to_vec()
    };
    let command = argv.join(" ");
    let mut lost = None;
    let mut transcript = opts.transcript_dir.as_ref().and_then(|dir| {
        Transcript::create(dir, &command, cols)
            .map_err(|err| {
                tracing::warn!(error = %err, "no transcript");
                lost = Some(err);
            })
            .ok()
    });
    // Folded is not hidden only if it can be read back (design §13,
    // 2026-10-16): with no transcript, pacman's lines stay as printed.
    let live = opts.live && transcript.is_some();
    if let Some(err) = &lost {
        writeln!(
            out,
            "paclens: no transcript ({err}); pacman's output stays as printed"
        )?;
    }

    let mut pty = if shared {
        spawn_shared(argv, rows, cols)?
    } else {
        spawn(argv, rows, cols)?
    };
    let mut size = (cols, rows);
    let mut reader = std::mem::replace(&mut pty.reader, Box::new(io::empty()));
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    // After the reader and its channel, so it drops before them: an early
    // return waits for the child while its output is still drained (a child
    // blocked on a full pty would never exit), and before `pty`, whose
    // master fd it borrows.
    let mut input = Input {
        writer: pty.writer.take(),
        pid: pty.child.process_id(),
        master: pty.master_fd(),
        shared,
    };
    let _raw = opts.keys.then(RawGuard::new).transpose()?;

    let start = Instant::now();
    let mut last_bytes = start;
    let mut settler = Settler::new(cols);
    let shown = match opts.auto {
        Some(_) => format!("{command} {} full auto on", opts.styles.bullet()),
        None => command.clone(),
    };
    let mut model = Run::new(&shown, medians, opts.installed.clone());
    let mut painter = Painter::new(live, rows, cols);
    // The painter hides the cursor; this shows it again on any way out.
    // Lazy: an eager guard would drop at once and write to stdout in plain mode.
    let _cursor = live.then(|| CursorGuard);
    if opts.keys {
        painter = painter.raw();
    }
    // The question pacman waits on, kept while an answer is typed after it.
    let mut asked = String::new();
    // Full auto looked at that question, and told the user about it.
    let (mut judged, mut notified) = (false, false);
    // The line the user last typed at, and when: theirs to answer.
    let mut typed: Option<(String, Instant)> = None;
    let status = loop {
        let now = start.elapsed();
        while let Ok(bytes) = rx.try_recv() {
            last_bytes = Instant::now();
            take(
                &bytes,
                now,
                &mut settler,
                &mut model,
                &mut painter,
                &mut transcript,
                out,
            )?;
        }
        read_log(&mut log, &mut model, &mut transcript, now);
        if opts.keys {
            while event::poll(Duration::ZERO)? {
                if let Event::Key(k) = event::read()?
                    && k.kind != KeyEventKind::Release
                    && let Some(bytes) = encode_key(k)
                {
                    if bytes == b"\x03" {
                        full_auto::interrupt_typed();
                    }
                    input.send(&bytes)?;
                    typed = Some((settler.partial(), Instant::now()));
                }
            }
        }
        model.observe_screen(&settler.tail(40), now);
        let exited = pty.child.try_wait()?;
        if exited.is_some() {
            input.reaped();
        }
        let partial = settler.partial();
        // A slow echo leaves the question looking unanswered. Keys typed at no
        // line at all may have met one that was just arriving.
        typed = typed.filter(|(line, at)| match line.as_str() {
            "" => at.elapsed() < TYPED_AHEAD,
            line => partial.starts_with(line),
        });
        if may_be_question(&partial) && last_bytes.elapsed() >= IDLE {
            asked = partial.clone();
        } else if !answering(&partial, &asked) {
            asked.clear();
        }
        if asked.is_empty() {
            (judged, notified) = (false, false);
        } else if opts.auto.is_some() {
            if !judged && typed.is_none() && last_bytes.elapsed() >= full_auto::QUIET {
                judged = true;
                if full_auto::routine_asker(partial.trim_end()) == Some("pacman")
                    && input
                        .pid
                        .is_some_and(|p| full_auto::may_answer(p, "pacman"))
                {
                    if let Ok(mut log) = UpdateLog::open_default() {
                        log.line(&full_auto::log_line("pacman"));
                    }
                    input.send(full_auto::YES)?;
                    notified = true;
                }
            }
            if !notified && last_bytes.elapsed() >= full_auto::NOBODY_CAME {
                notified = true;
                full_auto::notify_waiting();
            }
        }
        let idle = (!asked.is_empty())
            .then(|| question_rows(&partial, settler.tail(20.min(usize::from(rows / 2)))));
        // The pane can change size mid-run: draw and erase at its size now,
        // and let pacman's terminal follow.
        if let Ok((c, r)) = terminal::size()
            && (c, r) != size
        {
            size = (c, r);
            painter.resize(r, c);
            // A shared sudo saw the resize on our terminal first and told
            // pacman, which may read this pty's size before it changes: its
            // width then catches up on the next resize (sudo 1.9.17p2).
            pty.resize(r, c);
            settler.resize(c);
        }
        painter.tick(out, &model, now, idle.as_deref(), &opts.styles)?;
        painter.prompt(out, &settler.partial(), idle.is_some())?;
        if let Some(status) = exited {
            break status;
        }
        std::thread::sleep(TICK);
    };

    drop(input);
    // The child is gone: close the pty so the reader sees EOF, take what it
    // still had, then the log to its end — pacman can write `transaction
    // started` and exit between two ticks.
    drop(pty.close());
    let now = start.elapsed();
    while let Ok(bytes) = rx.recv_timeout(Duration::from_millis(200)) {
        take(
            &bytes,
            now,
            &mut settler,
            &mut model,
            &mut painter,
            &mut transcript,
            out,
        )?;
    }
    // A last line pacman never ended with a newline still counts.
    let rest = settler.partial();
    if !rest.is_empty() {
        model.apply_line(&rest, now);
        painter.line(out, &rest)?;
    }
    read_log(&mut log, &mut model, &mut transcript, now);
    // One more frame, so what came in after the last tick goes up too.
    painter.tick(out, &model, now, None, &opts.styles)?;
    let code = exit_code(&status);
    model.finish(code, now);
    let transcript_path = opts
        .transcript_dir
        .as_ref()
        .filter(|_| transcript.is_some())
        .map(|d| d.join(TRANSCRIPT).display().to_string())
        .unwrap_or_default();
    let lines = closing(&model, cols, &transcript_path, &opts.styles);
    painter.close(out, &model, &lines)?;
    // Folded is not hidden only if it can be read back (design §13,
    // 2026-10-16): a transcript that stopped short says so.
    drop(_raw);
    if let Some(err) = transcript.as_ref().and_then(|t| t.lost.as_ref()) {
        writeln!(out, "paclens: the transcript is incomplete ({err})")?;
    }
    Ok(code)
}

/// Does this step share our session ([`spawn_shared`])? Only a `sudo` step
/// after a `sudo -v` here, and only if `fresh` — checked now, not at priming:
/// the timestamp may have lapsed since. Lapsed, the step gets its own session
/// and sudo asks inside the view.
fn shares(primed: bool, argv: &[String], fresh: impl FnOnce() -> bool) -> bool {
    primed && argv.first().is_some_and(|p| p == "sudo") && fresh()
}

/// `sudo -n …`: a shared sudo that would still ask (the timestamp went
/// between the check and the step, or the command's rule wants its own
/// password) would ask on our terminal, where the raw view reads the keys.
/// `-n` makes it fail instead, with sudo's own message on the pty.
fn never_ask(argv: &[String]) -> Vec<String> {
    let mut out = argv.to_vec();
    out.insert(1, "-n".to_string());
    out
}

/// The keys' way into the child, and what an early return does with it.
struct Input {
    writer: Option<Box<dyn Write + Send>>,
    /// The child, until it is reaped: after that its pid may be reused.
    pid: Option<u32>,
    master: Option<std::os::fd::RawFd>,
    /// Keys the pty cannot turn into signals are sent as signals.
    shared: bool,
}

impl Input {
    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        if let Some(w) = self.writer.as_mut() {
            w.write_all(bytes)?;
            w.flush()?;
        }
        if let (true, Some(pid), Some(sig)) = (self.shared, self.pid, signal_for(bytes)) {
            signal(pid, sig);
        }
        Ok(())
    }

    fn reaped(&mut self) {
        self.pid = None;
    }
}

impl Drop for Input {
    /// On an early return the child still runs. Its input closes without a
    /// word (portable-pty would send `\n` and EOF, and a waiting `[Y/n]`
    /// reads that as yes), it is hung up, and waited for: the next step must
    /// not start while pacman still holds its lock.
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            let writer = self.writer.take();
            if self.master.is_some_and(mute_eof) {
                drop(writer);
            } else {
                // Unmuted it would answer: keep the fd open instead.
                std::mem::forget(writer);
            }
            signal(pid, libc::SIGHUP);
            reap(pid);
        }
    }
}

/// The signal a key stands for when the pty is nobody's terminal and the
/// line discipline cannot raise it ([`spawn_shared`]). Not ^Z: it would stop
/// sudo, and sudo stops our whole process group with it.
fn signal_for(bytes: &[u8]) -> Option<i32> {
    match bytes {
        [0x03] => Some(libc::SIGINT),
        [0x1c] => Some(libc::SIGQUIT),
        _ => None,
    }
}

/// pty output that arrived `at`: into the transcript, the screen, the model
/// and (plain mode) stdout.
fn take(
    bytes: &[u8],
    at: Duration,
    settler: &mut Settler,
    model: &mut Run,
    painter: &mut Painter,
    transcript: &mut Option<Transcript>,
    out: &mut impl Write,
) -> io::Result<()> {
    if let Some(t) = transcript {
        t.record(at, bytes);
    }
    for (l, styled) in settler.feed_styled(bytes) {
        model.apply_line_styled(&l, &styled, at);
        painter.line(out, &l)?;
    }
    Ok(())
}

pub(crate) fn read_log(
    log: &mut LogTail,
    model: &mut Run,
    transcript: &mut Option<Transcript>,
    at: Duration,
) {
    for line in log.read() {
        if let Some(t) = transcript {
            t.log_line(&line);
        }
        if let Some((_, ev)) = classify_log(&line) {
            model.apply_log(ev, at);
        }
    }
}

/// The last-run transcript. Writes after [`Transcript::create`] are best
/// effort: a failure never stops the run, but the first one is kept in
/// `lost` so the end can say the transcript is incomplete.
pub struct Transcript {
    out: File,
    timing: File,
    log: File,
    last: Duration,
    lost: Option<io::Error>,
}

impl Transcript {
    /// Create (or replace) the three files in `dir`, private to the user, and
    /// write the `Script started on …` header naming `command` and the width.
    pub fn create(dir: &Path, command: &str, cols: u16) -> io::Result<Self> {
        let mut out = private_file(&dir.join(TRANSCRIPT))?;
        let timing = private_file(&dir.join(TRANSCRIPT_TIMING))?;
        let log = private_file(&dir.join(TRANSCRIPT_LOG))?;
        let started = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%:z");
        writeln!(
            out,
            "Script started on {started} [COMMAND=\"{command}\" COLUMNS=\"{cols}\"]"
        )?;
        Ok(Self {
            out,
            timing,
            log,
            last: Duration::ZERO,
            lost: None,
        })
    }

    /// Append pty output that arrived `at` (since the run started).
    pub fn record(&mut self, at: Duration, bytes: &[u8]) {
        let delta = at.saturating_sub(self.last);
        self.last = at;
        let result = self
            .out
            .write_all(bytes)
            .and_then(|()| writeln!(self.timing, "{:.6} {}", delta.as_secs_f64(), bytes.len()));
        if let Err(err) = result {
            tracing::warn!(error = %err, "transcript write failed");
            self.lost.get_or_insert(err);
        }
    }

    /// Append one pacman.log line.
    pub fn log_line(&mut self, line: &str) {
        if let Err(err) = writeln!(self.log, "{line}") {
            tracing::warn!(error = %err, "transcript log write failed");
            self.lost.get_or_insert(err);
        }
    }
}

/// Bracket pacman's step in a session where every step shares one pty (the
/// dashboard's console). A terminal ignores an OSC it does not know.
pub const RECORD: &str = "\x1b]7727;record\x07";
pub const RECORD_END: &str = "\x1b]7727;ended_\x07";

/// Keeps the transcript of the step between the two marks, as [`run`] does
/// for its own pty, so a failure in the dashboard can be read back too (#84).
pub struct Recorder {
    dir: PathBuf,
    log: PathBuf,
    command: String,
    cols: u16,
    /// Bytes not looked at yet: a mark can be cut in two by a read.
    pending: Vec<u8>,
    open: Option<(Option<Transcript>, LogTail, Instant)>,
}

impl Recorder {
    pub fn new(dir: PathBuf, log: PathBuf, command: String, cols: u16) -> Self {
        Self {
            dir,
            log,
            command,
            cols,
            pending: Vec::new(),
            open: None,
        }
    }

    /// The dashboard follows the same boundaries even if the cache is read-only.
    pub fn feed(&mut self, bytes: &[u8], mut observe: impl FnMut(&[u8])) {
        self.pending.extend_from_slice(bytes);
        loop {
            let mark = if self.open.is_some() {
                RECORD_END
            } else {
                RECORD
            }
            .as_bytes();
            let at = self.pending.windows(mark.len()).position(|w| w == mark);
            // Without the mark, hold back only what could be its beginning.
            let keep = (1..mark.len())
                .rev()
                .find(|&n| self.pending.ends_with(&mark[..n]))
                .unwrap_or(0);
            let upto = at.unwrap_or(self.pending.len() - keep);
            if let Some((transcript, _, start)) = &mut self.open
                && upto > 0
            {
                if let Some(t) = transcript {
                    t.record(start.elapsed(), &self.pending[..upto]);
                }
                observe(&self.pending[..upto]);
            }
            self.pending.drain(..upto + at.map_or(0, |_| mark.len()));
            if at.is_none() {
                return;
            }
            if self.open.is_some() {
                self.finish();
            } else {
                let transcript = Transcript::create(&self.dir, &self.command, self.cols)
                    .map_err(|err| tracing::warn!(error = %err, "no transcript"))
                    .ok();
                self.open = Some((transcript, LogTail::open(&self.log), Instant::now()));
            }
        }
    }

    /// The step is over, or the session is (^C never reaches the end mark).
    pub fn finish(&mut self) {
        if let Some((Some(mut transcript), mut log, _)) = self.open.take() {
            for line in log.read() {
                transcript.log_line(&line);
            }
        }
    }
}

/// Open `path` for writing, truncated, mode 0600 — also when it already
/// existed with wider permissions, so a replaced file stays private.
fn private_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv<const N: usize>(a: [&str; N]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("paclens-live-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_log_names_what_a_run_changed_and_nothing_before_it() {
        let path = temp_dir("changes").join("pacman.log");
        let line = |t: &str| format!("[2026-12-27T06:13:22+0530] {t}\n");
        fs::write(&path, line("[ALPM] upgraded old (1-1 -> 2-1)")).unwrap();
        let mut log = LogTail::open(&path);
        assert_eq!(log.packages(), Some(HashSet::new()));
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(line("[PACMAN] starting full system upgrade").as_bytes())
            .unwrap();
        f.write_all(line("[ALPM] upgraded foo (1-1 -> 2-1)").as_bytes())
            .unwrap();
        assert_eq!(log.packages(), Some(HashSet::from(["foo".to_string()])));
        let gone = path.with_extension("gone");
        assert_eq!(LogTail::open(&gone).packages(), None, "no log: unknown");
    }

    #[test]
    fn only_a_primed_sudo_step_with_a_fresh_timestamp_shares() {
        let sudo = argv(["sudo", "pacman", "-Syu"]);
        assert!(shares(true, &sudo, || true));
        assert!(!shares(true, &sudo, || false), "lapsed: own session");
        assert!(!shares(true, &argv(["doas", "pacman", "-Syu"]), || true));
        assert!(!shares(true, &argv(["pacman", "-S", "x"]), || true));
        assert!(
            !shares(false, &sudo, || panic!("checked without a prime")),
            "`paclens pacman` never asks sudo"
        );
    }

    #[test]
    fn a_shared_sudo_never_asks() {
        assert_eq!(
            never_ask(&argv(["sudo", "pacman", "-Syu"])),
            argv(["sudo", "-n", "pacman", "-Syu"])
        );
    }

    /// An early return hangs the child up, reaps it, and closes its input
    /// without an answer.
    #[test]
    fn an_early_return_hangs_up_and_reaps() -> anyhow::Result<()> {
        let dir = temp_dir("early");
        let seen = dir.join("seen");
        let script = format!(
            "trap 'echo hup > {f}; exit 3' HUP; read -r a; echo \"got[$a]\" > {f}",
            f = seen.display()
        );
        let mut pty = spawn(&sh(&script), 5, 40)?;
        std::thread::sleep(Duration::from_millis(300)); // into `read`
        let pid = pty.child.process_id();
        drop(Input {
            writer: pty.writer.take(),
            pid,
            master: pty.master_fd(),
            shared: false,
        });
        assert_eq!(fs::read_to_string(&seen)?.trim(), "hup");
        // The hangup wins the race to the child either way: what proves no
        // answer went is the muted EOF the writer's drop checks.
        // SAFETY: termios is plain data, filled by tcgetattr.
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        let fd = pty.master_fd().unwrap_or(-1);
        assert_eq!(unsafe { libc::tcgetattr(fd, &mut t) }, 0);
        assert_eq!(t.c_cc[libc::VEOF], 0, "the writer dropped unmuted");
        let raw = pid.and_then(|p| i32::try_from(p).ok()).unwrap_or(-1);
        // SAFETY: waitpid writes only to `status`.
        let again = unsafe { libc::waitpid(raw, &mut 0, libc::WNOHANG) };
        assert_eq!(again, -1, "already reaped");
        Ok(())
    }

    #[test]
    fn only_ctrl_c_and_backslash_become_signals() {
        assert_eq!(signal_for(&[0x03]), Some(libc::SIGINT));
        assert_eq!(signal_for(&[0x1c]), Some(libc::SIGQUIT));
        assert_eq!(signal_for(&[0x1a]), None, "^Z would stop paclens too");
        assert_eq!(signal_for(b"y"), None);
        assert_eq!(signal_for(&[0x03, 0x03]), None);
    }

    /// Whatever the reads cut in two, only the marked step is kept (#84).
    #[test]
    fn a_recorder_keeps_the_bytes_between_the_marks() {
        let dir = temp_dir("recorder");
        let log = dir.join("pacman.log");
        fs::write(&log, "old\n").unwrap();
        let stream = format!("before{RECORD}one\x1b[1m two{RECORD_END}after");
        for size in [1, 7, stream.len()] {
            let mut rec = Recorder::new(dir.clone(), log.clone(), "sudo pacman -Syu".into(), 90);
            let mut live = Vec::new();
            for chunk in stream.as_bytes().chunks(size) {
                rec.feed(chunk, |bytes| live.extend_from_slice(bytes));
            }
            assert_eq!(live, b"one\x1b[1m two");
            rec.finish();
            let kept = fs::read_to_string(dir.join(TRANSCRIPT)).unwrap();
            let (head, body) = kept.split_once('\n').unwrap();
            assert!(
                head.contains("COMMAND=\"sudo pacman -Syu\" COLUMNS=\"90\""),
                "{head}"
            );
            assert_eq!(body, "one\x1b[1m two", "reads of {size}");
        }
        // ^C: no end mark. And the log lines of the step, not the old ones.
        let mut rec = Recorder::new(dir.clone(), log.clone(), "x".into(), 80);
        rec.feed(format!("{RECORD}cut").as_bytes(), |_| {});
        fs::write(&log, "old\nnew\n").unwrap();
        rec.finish();
        assert!(
            fs::read_to_string(dir.join(TRANSCRIPT))
                .unwrap()
                .ends_with("\ncut")
        );
        assert_eq!(
            fs::read_to_string(dir.join(TRANSCRIPT_LOG)).unwrap(),
            "new\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_pacman_steps() {
        assert!(is_pacman_transaction(&argv(["sudo", "pacman", "-Syu"])));
        assert!(is_pacman_transaction(&argv(["pacman", "-S", "foo"])));
        assert!(!is_pacman_transaction(&argv(["paru", "-Syu"])));
        assert!(!is_pacman_transaction(&argv(["sudo", "flatpak", "update"])));
    }

    #[test]
    fn detects_pacman_behind_every_escalation_tool() {
        assert!(is_pacman_transaction(&argv(["doas", "pacman", "-Syu"])));
        assert!(is_pacman_transaction(&argv(["pkexec", "pacman", "-Syu"])));
    }

    #[test]
    fn empty_and_bare_escalation_are_not_pacman() {
        assert!(!is_pacman_transaction(&[]));
        assert!(!is_pacman_transaction(&argv(["sudo"])));
    }

    #[test]
    fn only_one_escalation_tool_is_skipped() {
        assert!(!is_pacman_transaction(&argv(["sudo", "sudo", "pacman"])));
    }

    #[test]
    fn transcript_is_private_and_replaced() {
        let dir = temp_dir("replaced");
        // A leftover with wide permissions must come back private.
        fs::write(dir.join(TRANSCRIPT), "old run").unwrap();
        fs::set_permissions(dir.join(TRANSCRIPT), fs::Permissions::from_mode(0o644)).unwrap();

        let mut first = Transcript::create(&dir, "sudo pacman -Syu", 80).unwrap();
        first.record(Duration::from_millis(10), b"first");
        first.log_line("first log");
        drop(first);
        let mut second = Transcript::create(&dir, "sudo pacman -S foo", 80).unwrap();
        second.record(Duration::from_millis(10), b"second");
        second.log_line("second log");
        drop(second);

        for name in [TRANSCRIPT, TRANSCRIPT_TIMING, TRANSCRIPT_LOG] {
            assert_eq!(mode(&dir.join(name)), 0o600, "{name}");
        }
        let out = fs::read_to_string(dir.join(TRANSCRIPT)).unwrap();
        assert!(out.contains("second") && !out.contains("first") && !out.contains("old run"));
        assert!(out.contains("[COMMAND=\"sudo pacman -S foo\" COLUMNS=\"80\"]"));
        assert_eq!(
            fs::read_to_string(dir.join(TRANSCRIPT_TIMING)).unwrap(),
            "0.010000 6\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join(TRANSCRIPT_LOG)).unwrap(),
            "second log\n"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn transcript_matches_the_script_format() {
        let dir = temp_dir("format");
        let mut t = Transcript::create(&dir, "sudo pacman -Syu", 80).unwrap();
        t.record(Duration::from_micros(226_000), b"[sudo] password for me: ");
        t.record(Duration::from_micros(4_348_530), b"\r\n");
        drop(t);

        let out = fs::read_to_string(dir.join(TRANSCRIPT)).unwrap();
        let (header, body) = out.split_once('\n').unwrap();
        assert!(header.starts_with("Script started on "), "{header}");
        assert!(
            header.ends_with(" [COMMAND=\"sudo pacman -Syu\" COLUMNS=\"80\"]"),
            "{header}"
        );
        // `2026-10-16 11:35:31+05:30`: date, time, numeric offset with a colon.
        let stamp = header
            .trim_start_matches("Script started on ")
            .split(" [")
            .next()
            .unwrap();
        assert_eq!(stamp.len(), 25, "{stamp}");
        assert!(chrono::DateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S%:z").is_ok());
        assert_eq!(body, "[sudo] password for me: \r\n");

        // Deltas since the previous record, six decimals, then byte count.
        assert_eq!(
            fs::read_to_string(dir.join(TRANSCRIPT_TIMING)).unwrap(),
            "0.226000 24\n4.122530 2\n"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn create_fails_when_the_dir_is_missing() {
        let dir = std::env::temp_dir().join(format!("paclens-live-missing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(Transcript::create(&dir, "pacman -Syu", 80).is_err());
    }

    fn opts(tag: &str) -> (ViewOptions, std::path::PathBuf) {
        let dir = temp_dir(tag);
        let log = dir.join("pacman.log");
        fs::write(&log, "[2026-10-20T10:00:00+0530] [PACMAN] synchronizing\n").unwrap();
        let o = ViewOptions {
            styles: Styles::resolve(true, crate::config::ColorTheme::Dark, false),
            live: false,
            keys: false,
            installed: HashMap::new(),
            log_from: "7".into(),
            log,
            transcript_dir: Some(dir.clone()),
            primed: false,
            auto: None,
        };
        (o, dir)
    }

    fn sh(script: &str) -> Vec<String> {
        argv(["sh", "-c", script])
    }

    #[test]
    fn live_run_reports_child_exit_code() {
        let (o, dir) = opts("exit");
        let mut out = Vec::new();
        let script = "printf ':: Synchronizing package databases...\\n core\\n'; exit 3";
        let code = run(&sh(script), &o, &mut out).unwrap();
        assert_eq!(code, Some(3));
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains(" core\n"), "{text:?}");
        assert!(text.contains("pacman exit 3"), "{text:?}");
        assert!(!text.contains('\x1b'), "{text:?}");
        let recorded = fs::read_to_string(dir.join(TRANSCRIPT)).unwrap();
        assert!(recorded.contains(" core"));
    }

    /// A `Write` the test can read while `run` still holds it.
    #[derive(Clone, Default)]
    struct Shared(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn plain_mode_prints_idle_prompt() {
        let (o, _) = opts("idle");
        let out = Shared::default();
        let mut w = out.clone();
        let child = std::thread::spawn(move || {
            run(&sh("printf ':: Proceed? [Y/n] '; sleep 2"), &o, &mut w).unwrap()
        });
        std::thread::sleep(Duration::from_millis(1200));
        let seen = String::from_utf8_lossy(&out.0.lock().unwrap()).into_owned();
        assert!(!child.is_finished());
        assert!(seen.contains(":: Proceed? [Y/n]"), "{seen:?}");
        assert_eq!(child.join().unwrap(), Some(0));
    }

    #[test]
    fn log_lines_written_just_before_exit_are_read() {
        let (o, _) = opts("log");
        // ponytail: the race (log line, exit, between two ticks) cannot be
        // forced from here; this pins the outcome, not the post-exit read.
        let log = o.log.display();
        let script = format!(
            "echo '[2026-10-20T10:00:01+0530] [PACMAN] Running pacman -S foo' >> {log}; \
             sleep 0.2; echo '[2026-10-20T10:00:01+0530] [ALPM] transaction started' >> {log}"
        );
        let mut out = Vec::new();
        assert_eq!(run(&sh(&script), &o, &mut out).unwrap(), Some(0));
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("nothing to do"), "{text:?}");
    }

    #[test]
    fn last_line_without_newline_is_kept() {
        for live in [false, true] {
            let (mut o, _) = opts(if live { "tail-live" } else { "tail-plain" });
            o.live = live;
            let mut out = Vec::new();
            let script = "printf 'odd line\\nerror: final failure %0600d' 0; exit 1";
            assert_eq!(run(&sh(script), &o, &mut out).unwrap(), Some(1));
            let text = String::from_utf8_lossy(&out);
            assert!(text.contains("odd line"), "live {live}: {text:?}");
            assert!(
                text.contains("error: final failure 000"),
                "live {live}: {text:?}"
            );
        }
    }

    #[test]
    fn a_failed_transcript_write_is_kept_for_the_end() {
        let dir = temp_dir("lost");
        let mut t = Transcript::create(&dir, "pacman -Syu", 80).unwrap();
        t.record(Duration::ZERO, b"ok\n");
        assert!(t.lost.is_none());
        // A read-only handle stands in for a full disk.
        t.out = File::open(dir.join(TRANSCRIPT)).unwrap();
        t.record(Duration::ZERO, b"lost\n");
        assert!(t.lost.is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_transcript_keeps_output_as_printed() {
        let (mut o, dir) = opts("no-transcript");
        o.live = true;
        o.transcript_dir = Some(dir.join("missing"));
        let mut out = Vec::new();
        assert_eq!(
            run(&sh("printf 'odd line\\n'"), &o, &mut out).unwrap(),
            Some(0)
        );
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("paclens: no transcript ("), "{text:?}");
        assert!(text.contains("odd line\n"), "{text:?}");
        assert!(!text.contains(TRANSCRIPT), "{text:?}");
    }

    #[test]
    fn signal_exit_is_reported() {
        let (o, _) = opts("signal");
        let mut out = Vec::new();
        assert_eq!(run(&sh("kill -INT $$"), &o, &mut out).unwrap(), None);
        assert!(String::from_utf8_lossy(&out).contains("signal"));
    }

    #[test]
    fn view_steps_carry_no_executor_header() {
        let (opts, _) = opts("announce");
        let r = ViewRunner { opts };
        assert!(!r.announces(&argv(["sudo", "pacman", "-Syu"])));
        assert!(r.announces(&argv(["paru", "-Syu"])));
    }

    #[test]
    fn non_pacman_steps_go_to_the_terminal_runner() {
        let (opts, _) = opts("runner");
        assert_eq!(ViewRunner { opts }.run(&argv(["true"])).unwrap(), Some(0));
    }

    /// `restart --auto` tells this run's packages from an earlier one's by it.
    #[test]
    fn a_step_knows_where_the_log_was_when_the_run_began() {
        let (opts, _) = opts("log-from");
        let step = argv(["sh", "-c", "exit $PACLENS_LOG_FROM"]);
        assert_eq!(ViewRunner { opts }.run(&step).unwrap(), Some(7));
    }
}
