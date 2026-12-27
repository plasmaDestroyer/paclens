//! Full auto (#27): the one question it answers, who may be answered, and how
//! it tells the user that a run waits. Shared by the dashboard's console, the
//! pacman view and `paclens update --auto`, so they cannot disagree.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// No output for this long: the program waits for an answer.
pub const QUIET: Duration = Duration::from_millis(600);
/// A question that has waited this long is worth a desktop notification.
pub const NOBODY_CAME: Duration = Duration::from_secs(10);
pub const YES: &[u8] = b"y\r";
/// What a shell run writes to its `--auto-session` file while pacman runs
/// under the live view, and while the AUR helper has the terminal. Nothing
/// there means a hook or another source: their questions are the user's.
pub const VIEW: &str = "view";
pub const HELPER: &str = "helper";

/// What full auto gives up, said before it is turned on (design §4).
pub fn warning(paru: bool, sudo: bool) -> Vec<&'static str> {
    let mut lines = vec![
        "Updates will run without you: \"Proceed with installation?\" from pacman and paru is answered yes.",
        "You give up the last look at what gets installed.",
    ];
    if paru {
        lines.push("If paru is set to skip review, new AUR build scripts run unseen.");
    }
    if sudo {
        lines.push("sudo stays unlocked until the run ends, for anything running as you.");
        lines.push("A few system helpers may be restarted at the end.");
    }
    lines.extend([
        "",
        "It still stops for you when a package is replaced or removed, for keys, providers, PKGBUILD review and passwords.",
    ]);
    lines
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn note_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

/// A shell run under full auto leads its session, and a leader that dies
/// hangs up on whatever is still running. So ^C must not kill it while the
/// AUR helper cleans up: it is noted here and acted on by
/// [`stop_if_interrupted`]. Children get the default back when they start.
pub fn hold_interrupt() {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(
            libc::SIGINT,
            note_interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t,
        )
    };
}

/// ^C typed at the live view: it reads the keys itself, so no signal came.
pub fn interrupt_typed() {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

/// Pass a ^C typed at the view on to the rest of the run, once the view has
/// given the terminal back: the steps beside it and the ones to come.
pub fn pass_on_interrupt() {
    if INTERRUPTED.load(Ordering::Relaxed) {
        super::pty::interrupt_group();
        stop_if_interrupted();
    }
}

/// End the run here if ^C came, as it ends an ordinary one.
pub fn stop_if_interrupted() {
    if INTERRUPTED.load(Ordering::Relaxed) {
        std::process::exit(130);
    }
}

/// The program asking `line`, when it is the one question full auto answers.
/// The whole line has to match: a replacement, a removal, a key, a provider
/// or a PKGBUILD review is the user's to answer (design §3, #27).
pub fn routine_asker(line: &str) -> Option<&'static str> {
    match line {
        ":: Proceed with installation? [Y/n]" => Some("pacman"),
        ":: Proceed with installation? [Y/n]:" => Some("paru"),
        _ => None,
    }
}

/// With `NewsOnUpgrade`, paru asks the same words after printing Arch news,
/// and nothing on the screen tells the two apart (#27).
fn paru_may_ask_about_news() -> bool {
    let user = directories::BaseDirs::new().map(|d| d.config_dir().join("paru/paru.conf"));
    [
        std::env::var_os("PARU_CONF").map(Into::into),
        user,
        Some("/etc/paru.conf".into()),
    ]
    .into_iter()
    .flatten()
    .filter_map(|path: std::path::PathBuf| std::fs::read_to_string(path).ok())
    .any(|conf| sets_news(&conf))
}

/// An `Include` may set it too, and is not followed: that counts as set.
fn sets_news(conf: &str) -> bool {
    conf.lines()
        .filter_map(|l| l.split(['=', '#']).next())
        .any(|key| matches!(key.trim(), "NewsOnUpgrade" | "Include"))
}

/// Is `asker`, somewhere under `root`, the one waiting, and with the routine
/// question? See [`super::pty::waits_alone`].
pub fn may_answer(root: u32, asker: &str) -> bool {
    super::pty::waits_alone(root, asker) && !(asker == "paru" && paru_may_ask_about_news())
}

pub fn log_line(asker: &str) -> String {
    format!("{asker} asked \"Proceed with installation? [Y/n]\", answered y automatically")
}

pub fn notify_waiting() {
    notify(&["The update is waiting for your answer"]);
}

/// A reboot is due since this update. Nothing where a distribution's own hook
/// (cachyos-reboot-required, eos-reboot-recommended) already says so.
pub fn notify_reboot(
    update: &crate::config::schema::Update,
    note: &str,
) -> Option<std::thread::JoinHandle<()>> {
    let hooked = ["/usr/share/libalpm/hooks", "/etc/pacman.d/hooks"]
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .any(|e| e.file_name().to_string_lossy().contains("-reboot-re"));
    (update.notify_reboot && !hooked)
        .then(|| notify(&["--icon=system-reboot", "--urgency=critical", note]))
}

/// Best effort, and off this thread: the terminal says it too.
fn notify(args: &[&str]) -> std::thread::JoinHandle<()> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    std::thread::spawn(move || {
        let _ = std::process::Command::new("timeout")
            .args(["5", "notify-send", "--app-name=paclens", "paclens"])
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paru_news_is_the_users_to_read() {
        assert!(sets_news("[options]\nPgpFetch\n NewsOnUpgrade\n"));
        assert!(sets_news("Include = /etc/other.conf"));
        assert!(!sets_news("[options]\n#NewsOnUpgrade\nSkipReview\n"));
    }
}
