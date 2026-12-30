//! `paclens update --auto`: full auto in the shell (#27).
//!
//! The run is this same command again, on a pty of its own, with
//! `--auto-session`: the live view, hooks, `--parallel` and the one sudo
//! prompt work as they always do. This side passes the terminal through and
//! types `y` at the AUR helper's routine question, which only the pty's other
//! end can do. pacman's own is answered by its live view.

use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use crossterm::terminal;

use crate::executor::{UpdateLog, full_auto, pty};
use crate::tui::app::ExecView;

enum Event {
    Output(Vec<u8>),
    Typed(pty::Typed),
}

/// Run this command again under full auto; its exit code.
pub fn relay() -> anyhow::Result<u8> {
    let mut log = UpdateLog::open_default()?;
    let step_file = log
        .path()
        .with_extension(format!("auto-{}", std::process::id()));
    let mut argv = vec![
        std::env::current_exe()?
            .into_os_string()
            .into_string()
            .ok()
            .context("paclens is in a folder whose name is not UTF-8")?,
    ];
    argv.extend(std::env::args().skip(1));
    argv.push("--auto-session".into());
    argv.push(step_file.to_string_lossy().into_owned());

    let (cols, rows) = terminal::size().unwrap_or((80, 24));
    let mut title = crate::tui::RunTitle::default();
    terminal::enable_raw_mode()?;
    let status =
        pty::spawn_in(&argv, rows, cols, std::env::current_dir().ok(), &[]).and_then(|pty| {
            let _ = title.set(&mut std::io::stdout(), "full-auto");
            pump(pty, (cols, rows), &step_file, &mut log)
        });
    title.restore(&mut std::io::stdout());
    let _ = terminal::disable_raw_mode();
    let _ = std::fs::remove_file(&step_file);
    Ok(pty::exit_code(&status?).map_or(130, |code| u8::try_from(code).unwrap_or(1)))
}

/// Pass bytes both ways until the run ends. Writes to our terminal are best
/// effort: an early return would leave the run at a question with nobody there.
fn pump(
    mut pty: pty::Pty,
    mut size: (u16, u16),
    step_file: &std::path::Path,
    log: &mut UpdateLog,
) -> anyhow::Result<portable_pty::ExitStatus> {
    let (tx, events) = mpsc::channel();
    let output = std::mem::replace(&mut pty.reader, Box::new(std::io::empty()));
    forward(output, tx.clone(), Event::Output);
    forward(std::io::stdin(), tx, |bytes| {
        Event::Typed(pty::Typed(bytes))
    });

    let mut out = std::io::stdout();
    let mut view = ExecView::new(size.1, size.0);
    let status = loop {
        match events.recv_timeout(Duration::from_millis(50)) {
            Ok(Event::Output(bytes)) => {
                let _ = out.write_all(&bytes).and_then(|()| out.flush());
                view.feed(&bytes);
            }
            Ok(Event::Typed(bytes)) => {
                view.manual_input();
                type_in(&mut pty, &bytes.0);
            }
            Err(_) => {}
        }
        if let Ok(now) = terminal::size()
            && now != size
        {
            size = now;
            pty.resize(size.1, size.0);
            view.parser.screen_mut().set_size(size.1, size.0);
        }
        let step = std::fs::read_to_string(step_file).unwrap_or_default();
        // The view answers, and notifies, for its own step.
        if step != full_auto::VIEW {
            let now = Instant::now();
            if let Some(asker) = view.check_prompt(now, step == full_auto::HELPER) {
                let pid = pty.child.process_id();
                if pid.is_some_and(|pid| full_auto::may_answer(pid, asker)) {
                    log.line(&full_auto::log_line(asker));
                    type_in(&mut pty, full_auto::YES);
                } else {
                    view.leave_prompt();
                }
            }
            if view.should_notify(now) {
                full_auto::notify_waiting();
            }
        }
        match pty.child.try_wait() {
            Ok(None) => {}
            Ok(Some(status)) => break Ok(status),
            Err(err) => break Err(err),
        }
    };
    if status.is_err()
        && let Some(fd) = pty.master_fd()
    {
        pty::mute_eof(fd); // closing the pty must not answer anything
    }
    drop(pty.close());
    while let Ok(event) = events.recv_timeout(Duration::from_millis(200)) {
        if let Event::Output(bytes) = event {
            let _ = out.write_all(&bytes);
        }
    }
    let _ = out.flush();
    Ok(status?)
}

fn type_in(pty: &mut pty::Pty, bytes: &[u8]) {
    if let Some(w) = &mut pty.writer {
        let _ = w.write_all(bytes).and_then(|()| w.flush());
    }
}

fn forward(
    mut from: impl Read + Send + 'static,
    to: mpsc::Sender<Event>,
    event: fn(Vec<u8>) -> Event,
) {
    std::thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(n @ 1..) = from.read(&mut buf) {
            let sent = to.send(event(buf[..n].to_vec()));
            // It may have been a password, and the next read can be hours off.
            pty::wipe(&mut buf[..n]);
            if sent.is_err() {
                break;
            }
        }
    });
}
