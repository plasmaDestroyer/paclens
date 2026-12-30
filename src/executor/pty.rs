//! One pty spawn, shared by the TUI console and the pacman view (#81).
//!
//! A pty means sudo, doas, pkexec and pacman all see a real terminal: their
//! own prompts, echo control, colors and progress bars work untouched.

use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;

use anyhow::anyhow;
use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};

/// A command running on its own pty. Read its output from `reader`, type into
/// `writer`; [`Pty::close`] once the child exits so `reader` sees EOF.
pub struct Pty {
    pub child: Box<dyn Child + Send + Sync>,
    pub reader: Box<dyn Read + Send>,
    pub writer: Option<Box<dyn Write + Send>>,
    master: Box<dyn MasterPty + Send>,
}

impl Pty {
    /// pacman's terminal follows ours when the pane is resized.
    pub fn resize(&self, rows: u16, cols: u16) {
        let _ = self.master.resize(portable_pty::PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    /// The pty master, for [`mute_eof`].
    pub fn master_fd(&self) -> Option<std::os::fd::RawFd> {
        self.master.as_raw_fd()
    }

    /// Drop the writer and the master — closes the pty, which unblocks a
    /// reader on EOF/EIO. Hands back the child for whoever still needs it.
    pub fn close(self) -> Box<dyn Child + Send + Sync> {
        drop(self.writer);
        drop(self.master);
        self.child
    }
}

/// Spawn `argv` on a fresh `rows`×`cols` pty (clamped to at least 2×20).
/// The child leads a new session with the pty as its terminal.
pub fn spawn(argv: &[String], rows: u16, cols: u16) -> anyhow::Result<Pty> {
    spawn_in(argv, rows, cols, None, &[])
}

/// [`spawn`] in `dir`, with `env` on top; without a `dir` the command starts
/// in the home directory.
pub fn spawn_in(
    argv: &[String],
    rows: u16,
    cols: u16,
    dir: Option<std::path::PathBuf>,
    env: &[(&str, std::ffi::OsString)],
) -> anyhow::Result<Pty> {
    let (program, args) = argv.split_first().ok_or_else(|| anyhow!("empty command"))?;
    let pair = open(rows, cols)?;
    let mut cmd = CommandBuilder::new(program);
    cmd.args(args);
    if let Some(dir) = dir {
        cmd.cwd(dir);
    }
    if let Some(term) = term(std::env::var("TERM").ok().as_deref()) {
        cmd.env("TERM", term);
    }
    for (name, value) in env {
        cmd.env(name, value);
    }
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|err| anyhow!("failed to launch: {err}"))?;
    // The child holds the slave; dropping ours lets the reader see EOF.
    drop(pair.slave);
    finish(pair.master, child)
}

/// Started from an app menu there is no `TERM`, and `less` needs one. What
/// reads this pty understands xterm.
fn term(own: Option<&str>) -> Option<&'static str> {
    matches!(own, None | Some("" | "dumb")).then_some("xterm-256color")
}

/// Like [`spawn`], but the child stays in our session: its stdio is the pty,
/// its controlling terminal is still ours (#82). sudo keys its timestamp on
/// the controlling terminal and the session, so a `sudo -v` done here covers
/// it, while pacman still writes to and reads from the pty.
///
/// The pty is nobody's terminal, so ^C typed into it signals no one: the
/// caller sends it as a signal ([`signal`]). With sudo's default
/// `use_pty`, sudo also gives the command a hidden terminal of its own,
/// relayed to ours: a program under it that opens `/dev/tty` (pinentry, a
/// scriptlet's `stty`) reaches the user's terminal, not this pty. And
/// sudoers I/O logging turns the logged streams into pipes.
pub fn spawn_shared(argv: &[String], rows: u16, cols: u16) -> anyhow::Result<Pty> {
    let (program, args) = argv.split_first().ok_or_else(|| anyhow!("empty command"))?;
    let pair = open(rows, cols)?;
    let path = pair
        .master
        .tty_name()
        .ok_or_else(|| anyhow!("the pty has no name"))?;
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(&path)?;
    let child = std::process::Command::new(program)
        .args(args)
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave)
        .spawn()
        .map_err(|err| anyhow!("failed to launch `{program}`: {err}"))?;
    drop(pair.slave);
    finish(pair.master, Box::new(child))
}

fn open(rows: u16, cols: u16) -> anyhow::Result<portable_pty::PtyPair> {
    native_pty_system()
        .openpty(PtySize {
            rows: rows.max(2),
            cols: cols.max(20),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|err| anyhow!("failed to open a pty: {err}"))
}

fn finish(
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
) -> anyhow::Result<Pty> {
    let reader = master
        .try_clone_reader()
        .map_err(|err| anyhow!("failed to read the pty: {err}"))?;
    let writer = master.take_writer().ok();
    Ok(Pty {
        child,
        reader,
        writer,
        master,
    })
}

/// Clear the pty's EOF character. portable-pty's writer writes `\n` and EOF
/// to the child when dropped, unless EOF is unset: muted first, the writer
/// closes without answering anything for the user. `false`: not muted.
pub fn mute_eof(fd: std::os::fd::RawFd) -> bool {
    // SAFETY: termios is plain data, filled by tcgetattr before use.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut t) != 0 {
            return false;
        }
        t.c_cc[libc::VEOF] = 0;
        libc::tcsetattr(fd, libc::TCSANOW, &t) == 0
    }
}

/// Is there something to read, or an end to see, within `ms`? An error counts:
/// the read that follows reports it.
pub fn readable(fd: std::os::fd::RawFd, ms: i32) -> bool {
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: one live pollfd, as the count says.
        let ready = unsafe { libc::poll(&mut poll, 1, ms) };
        // A signal is not something to read.
        if ready != -1 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return ready != 0;
        }
    }
}

/// Give up the controlling terminal, for a child about to run in the
/// background: with `/dev/tty` it could draw a question over the one that
/// waits there, and full auto would answer it (#27). It stays in our process
/// group, so ^C still reaches it.
pub fn leave_terminal() -> io::Result<()> {
    // SAFETY: plain system calls, safe between fork and exec.
    unsafe {
        let fd = libc::open(c"/dev/tty".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
        if fd < 0 {
            let err = io::Error::last_os_error();
            // There is none to leave. Any other trouble leaves it unknown.
            return match err.raw_os_error() {
                Some(libc::ENXIO | libc::ENOENT) => Ok(()),
                _ => Err(err),
            };
        }
        let left = libc::ioctl(fd, libc::TIOCNOTTY);
        let err = io::Error::last_os_error();
        libc::close(fd);
        if left != 0 {
            return Err(err);
        }
    }
    Ok(())
}

/// Wait for `pid`, a child not yet reaped.
pub fn reap(pid: u32) {
    if let Ok(pid @ 1..) = i32::try_from(pid) {
        let mut status = 0;
        // SAFETY: waitpid writes only to `status`.
        while unsafe { libc::waitpid(pid, &mut status, 0) } == -1
            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
        {}
    }
}

/// Send `sig` to `pid`, a child not yet reaped. For a [`spawn_shared`] child
/// that is sudo, which passes it on to the command it runs.
pub fn signal(pid: u32, sig: i32) {
    // Never 0: kill(0, …) is our own process group.
    if let Ok(pid @ 1..) = i32::try_from(pid) {
        // SAFETY: kill(2) takes no pointers; the caller vouches for the pid.
        unsafe { libc::kill(pid, sig) };
    }
}

/// Is a `name` running somewhere under `root`, waiting, with nothing else
/// that could have drawn its question or be reading the answer? pacman and
/// paru wait for every program they start, so one that sits at a question has
/// no live child, and nothing beside it reads the terminal (#27).
pub fn waits_alone(root: u32, name: &str) -> bool {
    asker(&processes(), root, name, reads_terminal).is_some()
}

/// Is it the real sudo that reads the terminal `root` was started on? A
/// program can call itself sudo, but only the setuid one runs as root. And
/// nothing else may hold that terminal but those that wait for sudo: a
/// process left behind by a build would read along.
pub fn sudo_waits(root: u32) -> bool {
    let procs = processes();
    let find = |pid| procs.iter().find(|p| p.pid == pid);
    let Some(sudo) = asker(&procs, root, "sudo", reads_terminal).and_then(find) else {
        return false;
    };
    let ours = |pid: u32| std::fs::read_link(format!("/proc/{pid}/fd/0")).ok();
    let (Some(first), Some(terminal)) = (find(root), ours(root)) else {
        return false;
    };
    let mut waiting = vec![sudo.pid];
    while let Some(p) = waiting.last().copied().and_then(find)
        && p.pid != root
    {
        waiting.push(p.parent);
    }
    let holds = |p: &Proc| {
        // On it for sure: one we may not look into counts as reading.
        if p.tty == first.tty {
            return reads_terminal(p);
        }
        std::fs::read_dir(format!("/proc/{}/fd", p.pid))
            .into_iter()
            .flatten()
            .flatten()
            .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|file| file == terminal))
    };
    is_root(sudo.pid)
        && first.tty != 0
        && sudo.tty == first.tty
        && !procs.iter().any(|p| !waiting.contains(&p.pid) && holds(p))
}

fn is_root(pid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(format!("/proc/{pid}")).is_ok_and(|proc| proc.uid() == 0)
}

fn processes() -> Vec<Proc> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join("stat")).ok())
        .filter_map(|stat| parse_stat(&stat))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Proc {
    pid: u32,
    parent: u32,
    group: i32,
    /// 0 without a controlling terminal.
    tty: i32,
    /// The process group that terminal listens to.
    foreground: i32,
    stopped: bool,
    name: String,
}

/// `/proc/<pid>/stat`, or `None` for a process that has already ended.
fn parse_stat(stat: &str) -> Option<Proc> {
    // The name is in parentheses and may hold any character itself.
    let (pid, rest) = stat.split_once(" (")?;
    let (name, rest) = rest.rsplit_once(") ")?;
    let mut rest = rest.split_whitespace();
    let state = rest.next()?;
    if matches!(state, "Z" | "X") {
        return None;
    }
    let parent = rest.next()?.parse().ok()?;
    let group = rest.next()?.parse().ok()?;
    let _session = rest.next()?;
    Some(Proc {
        pid: pid.parse().ok()?,
        parent,
        group,
        tty: rest.next()?.parse().ok()?,
        foreground: rest.next()?.parse().ok()?,
        stopped: matches!(state, "T" | "t"),
        name: name.into(),
    })
}

/// Does this process hold a terminal open, on any descriptor? A program can
/// ask on its output as well. One of a terminal's that we may not look at
/// counts as yes, except `sudo -n`, which never asks: the loop that keeps
/// sudo unlocked.
fn reads_terminal(process: &Proc) -> bool {
    let proc = std::path::PathBuf::from(format!("/proc/{}", process.pid));
    if std::fs::read(proc.join("cmdline")).is_ok_and(|c| c.starts_with(b"sudo\0-n\0"))
        && is_root(process.pid)
    {
        return false;
    }
    let fds = match std::fs::read_dir(proc.join("fd")) {
        Ok(fds) => fds,
        Err(err) => return process.tty != 0 && err.kind() == io::ErrorKind::PermissionDenied,
    };
    fds.flatten()
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .any(|file| file.starts_with("/dev/pts") || file.to_string_lossy().starts_with("/dev/tty"))
}

fn asker(procs: &[Proc], root: u32, name: &str, reads: impl Fn(&Proc) -> bool) -> Option<u32> {
    let children = |pid| procs.iter().filter(move |p| p.parent == pid);
    // A process and everything below it.
    let tree = |top: u32| {
        let mut pids = vec![top];
        let mut i = 0;
        while let Some(&pid) = pids.get(i) {
            for child in children(pid) {
                if !pids.contains(&child.pid) {
                    pids.push(child.pid);
                }
            }
            i += 1;
        }
        pids
    };
    let under = tree(root);
    let mut askers = procs
        .iter()
        .filter(|p| p.name == name && under.contains(&p.pid));
    let (Some(asker), None) = (askers.next(), askers.next()) else {
        return None;
    };
    // Its terminal, ours or the one sudo gave it, has to be listening to it.
    if asker.stopped
        || children(asker.pid).next().is_some()
        || (asker.tty != 0 && asker.group != asker.foreground)
    {
        return None;
    }
    // Up to the root: whatever else was started on the way must not be
    // reading the terminal.
    let mut below = asker;
    while below.pid != root {
        let mut beside = children(below.parent).filter(|p| p.pid != below.pid);
        if beside.any(|b| {
            let pids = tree(b.pid);
            procs.iter().any(|p| pids.contains(&p.pid) && reads(p))
        }) {
            return None;
        }
        match procs.iter().find(|p| p.pid == below.parent) {
            Some(parent) => below = parent,
            None => return (below.parent == root).then_some(asker.pid),
        }
    }
    Some(asker.pid)
}

/// Overwrite typed bytes that may be a password.
pub fn wipe(bytes: &mut [u8]) {
    bytes.fill(0);
    std::hint::black_box(bytes);
}

/// Typed bytes on their way to a program: wiped wherever they end up, a
/// queue nobody reads any more included.
pub struct Typed(pub Vec<u8>);

impl Drop for Typed {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// End the run the way ^C ends it when no view reads the keys: a SIGINT for
/// our whole process group, background steps included.
pub fn interrupt_group() {
    // SAFETY: kill(2) takes no pointers; 0 is our own process group.
    unsafe { libc::kill(0, libc::SIGINT) };
}

/// The exit code, or `None` when a signal ended the process.
pub fn exit_code(status: &ExitStatus) -> Option<i32> {
    match status.signal() {
        Some(_) => None,
        None => Some(status.exit_code() as i32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alone(procs: &[Proc], root: u32, name: &str, reads: impl Fn(&Proc) -> bool) -> bool {
        asker(procs, root, name, reads).is_some()
    }

    #[test]
    fn a_program_always_gets_a_working_terminal() {
        assert_eq!(term(None), Some("xterm-256color"));
        assert_eq!(term(Some("dumb")), Some("xterm-256color"));
        assert_eq!(term(Some("foot")), None);
    }

    fn asks(script: &str) -> bool {
        let argv = ["sh", "-c", script].map(String::from);
        let pty = spawn(&argv, 5, 40).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let asks = sudo_waits(pty.child.process_id().unwrap());
        let mut child = pty.close();
        let _ = child.kill();
        let _ = child.wait();
        asks
    }

    #[test]
    fn a_program_that_calls_itself_sudo_is_not_sudo() {
        let dir = std::env::temp_dir().join(format!("paclens-sudo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("sudo");
        std::fs::copy("/usr/bin/cat", &fake).unwrap();
        let run = format!(
            "stty -echo; printf '[sudo] password for me: '; {}; true",
            fake.display()
        );
        assert!(!asks(&run));
        assert!(!asks(
            "stty -echo; printf '[sudo] password for me: '; read -r a"
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Needs a sudo that wants a password. It gets none: the terminal closes.
    #[test]
    #[ignore = "asks the real sudo"]
    fn the_real_sudo_is_known_when_it_asks() {
        assert!(asks("sudo -k true; true"));
        let quiet = "setsid sh -c 'sleep 3; true' >/dev/null 2>&1 & sudo -k true; true";
        assert!(asks(quiet), "a step in parallel is not on the terminal");
        let beside = "(setsid sleep 3 &); sudo -k true; true";
        assert!(!asks(beside), "something else holds the terminal");
    }

    #[test]
    fn spawn_streams_output_and_reports_exit_code() -> anyhow::Result<()> {
        let argv: Vec<String> = ["sh", "-c", "printf hi; exit 3"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut pty = spawn(&argv, 5, 40)?;
        let status = pty.child.wait()?;
        let mut reader = std::mem::replace(&mut pty.reader, Box::new(std::io::empty()));
        let _child = pty.close();
        let mut out = Vec::new();
        // EIO at EOF on Linux ptys is fine: everything was read before it.
        if let Err(err) = reader.read_to_end(&mut out) {
            assert_eq!(err.raw_os_error(), Some(5), "{err}");
        }
        assert!(String::from_utf8_lossy(&out).contains("hi"));
        assert_eq!(exit_code(&status), Some(3));
        Ok(())
    }

    /// What the child printed until it exited.
    fn output(mut pty: Pty) -> anyhow::Result<(ExitStatus, String)> {
        let status = pty.child.wait()?;
        let mut reader = std::mem::replace(&mut pty.reader, Box::new(std::io::empty()));
        let _child = pty.close();
        let mut out = Vec::new();
        let _ = reader.read_to_end(&mut out);
        Ok((status, String::from_utf8_lossy(&out).into_owned()))
    }

    /// Session id and controlling terminal (/proc/self/stat fields 6 and 7):
    /// the two sudo keys its timestamp on.
    const SID_CTTY: &str = "cut -d' ' -f6,7 /proc/self/stat";

    /// The child's `<sid> <tty_nr>`, then `tty` if its stdout is a terminal.
    fn probe() -> Vec<String> {
        let script = format!("echo $({SID_CTTY}); test -t 1 && echo tty || echo notty");
        ["sh", "-c", &script]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    fn ours() -> anyhow::Result<String> {
        let out = std::process::Command::new("sh")
            .args(["-c", SID_CTTY])
            .output()?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// #82: sudo finds a `sudo -v` done here only from our own session and
    /// terminal; the pty is still the child's stdout.
    #[test]
    fn a_shared_child_keeps_our_session_and_writes_to_the_pty() -> anyhow::Result<()> {
        let (_, out) = output(spawn_shared(&probe(), 5, 40)?)?;
        assert_eq!(
            out.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>(),
            [ours()?.as_str(), "tty"]
        );
        Ok(())
    }

    #[test]
    fn a_plain_child_leads_its_own_session() -> anyhow::Result<()> {
        let (_, out) = output(spawn(&probe(), 5, 40)?)?;
        let lines: Vec<&str> = out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        assert_ne!(lines.first().copied(), Some(ours()?.as_str()), "{out}");
        assert_eq!(lines.get(1).copied(), Some("tty"), "{out}");
        Ok(())
    }

    /// Dropping portable-pty's writer sends `\n` and EOF; muted, it sends
    /// nothing and a child waiting for an answer is still waiting.
    #[test]
    fn a_muted_writer_closes_without_answering() -> anyhow::Result<()> {
        let argv: Vec<String> = ["sh", "-c", "read -r a"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut pty = spawn(&argv, 5, 40)?;
        assert!(pty.master_fd().is_some_and(mute_eof));
        drop(pty.writer.take());
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(pty.child.try_wait()?.is_none(), "the child read an answer");
        pty.child.kill()?;
        pty.child.wait()?;
        Ok(())
    }

    #[test]
    fn only_a_childless_reader_under_our_child_waits_alone() {
        // Ours is terminal 1, listening to group 10; sudo gives pacman its own.
        let p = |pid, parent, name: &str| Proc {
            pid,
            parent,
            group: 10,
            tty: 1,
            foreground: 10,
            stopped: false,
            name: name.to_string(),
        };
        let pacman = Proc {
            group: 12,
            tty: 2,
            foreground: 12,
            ..p(12, 11, "pacman")
        };
        let run = [p(10, 1, "sh"), p(11, 10, "sudo"), pacman.clone()];
        let quiet = |_: &Proc| false;
        assert!(alone(&run, 10, "pacman", quiet));
        assert!(!alone(&run, 10, "paru", quiet));
        assert!(!alone(&run, 12345, "pacman", quiet), "not ours");
        let with = |extra| [&run[..], &[extra]].concat();
        assert!(!alone(&with(p(13, 12, "curl")), 10, "pacman", quiet));
        assert!(
            !alone(&with(p(13, 10, "pacman")), 10, "pacman", quiet),
            "which?"
        );
        assert!(alone(&with(p(13, 1, "pacman")), 10, "pacman", quiet));

        // Something beside it that reads the terminal may be the one asking.
        let beside = with(p(13, 10, "hook"));
        assert!(alone(&beside, 10, "pacman", quiet), "it reads /dev/null");
        assert!(!alone(&beside, 10, "pacman", |p| p.pid == 13));
        let detached = with(Proc {
            tty: 0,
            ..p(13, 10, "flatpak")
        });
        assert!(alone(&detached, 10, "pacman", quiet));
        assert!(
            !alone(&detached, 10, "pacman", |p| p.pid == 13),
            "a terminal it left can still be open"
        );

        // Nor what it started, however quiet it is itself.
        let wrapped = with(p(13, 10, "hook"));
        let wrapped = [&wrapped[..], &[p(14, 13, "sh")]].concat();
        assert!(alone(&wrapped, 10, "pacman", quiet));
        assert!(!alone(&wrapped, 10, "pacman", |p| p.pid == 14));

        // Stopped, or in the background of its terminal: not reading.
        let behind = Proc {
            group: 13,
            ..pacman.clone()
        };
        assert!(!alone(
            &[&run[..2], &[behind]].concat(),
            10,
            "pacman",
            quiet
        ));
        let as_pacman = |pacman| [p(10, 1, "sh"), pacman];
        assert!(alone(&as_pacman(p(12, 10, "pacman")), 10, "pacman", quiet));
        let stopped = Proc {
            stopped: true,
            ..pacman
        };
        assert!(!alone(
            &[&run[..2], &[stopped]].concat(),
            10,
            "pacman",
            quiet
        ));
        let background = Proc {
            group: 12,
            ..p(12, 10, "pacman")
        };
        assert!(!alone(&as_pacman(background), 10, "pacman", quiet));
    }

    /// stdin from nowhere is not enough: a question can come over `/dev/tty`.
    #[test]
    fn a_process_that_holds_the_terminal_open_counts_as_a_reader() -> anyhow::Result<()> {
        for (script, reads) in [
            ("exec </dev/null 7</dev/tty; echo up; exec sleep 5", true),
            (
                "exec </dev/null 7>&1 >/dev/null 2>&1; echo up >&7; exec sleep 5",
                true,
            ),
            (
                "echo up; exec </dev/null >/dev/null 2>&1; exec sleep 5",
                false,
            ),
            ("echo up; exec sleep 5", true),
        ] {
            let argv: Vec<String> = ["sh", "-c", script].iter().map(|s| s.to_string()).collect();
            let mut pty = spawn(&argv, 5, 40)?;
            let mut up = [0; 2];
            pty.reader.read_exact(&mut up)?;
            let pid = pty.child.process_id().ok_or_else(|| anyhow!("no pid"))?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
            let process = parse_stat(&stat).ok_or_else(|| anyhow!("gone"))?;
            // The last redirection comes after `up`.
            for _ in 0..100 {
                if reads_terminal(&process) != reads {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            assert_eq!(reads_terminal(&process), reads, "{script}");
            pty.child.kill()?;
            pty.child.wait()?;
        }
        Ok(())
    }

    #[test]
    fn typed_bytes_can_be_wiped() {
        let mut typed = Typed(b"hunter2".to_vec());
        wipe(&mut typed.0);
        assert_eq!(typed.0, [0; 7]);
    }

    #[test]
    fn stat_names_may_hold_anything_and_zombies_are_gone() {
        let proc = parse_stat("7 (a) R (b) T 3 8 9 1025 -1 0").unwrap();
        assert_eq!((proc.pid, proc.parent, proc.group), (7, 3, 8));
        assert_eq!((proc.tty, proc.foreground), (1025, -1));
        assert!(proc.stopped && proc.name == "a) R (b");
        assert_eq!(parse_stat("7 (curl) Z 3 7 7 0 -1"), None);
    }

    /// ^C typed into a shared pty raises nothing, so it is sent instead.
    #[test]
    fn a_signal_reaches_a_shared_child() -> anyhow::Result<()> {
        let argv: Vec<String> = ["sleep", "10"].iter().map(|s| s.to_string()).collect();
        let pty = spawn_shared(&argv, 5, 40)?;
        let pid = pty.child.process_id().ok_or_else(|| anyhow!("no pid"))?;
        signal(pid, libc::SIGINT);
        let (status, _) = output(pty)?;
        assert_eq!(exit_code(&status), None, "ended by the signal");
        Ok(())
    }
}
