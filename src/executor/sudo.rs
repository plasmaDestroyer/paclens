//! Privilege escalation model (design §11): check for `sudo`, `doas`,
//! `pkexec` in that order and use the first one found. If none exists,
//! privileged steps are skipped with a clear reason — paclens never guesses,
//! never caches credentials, never runs a privileged daemon (design §11).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) const CANDIDATES: [&str; 3] = ["sudo", "doas", "pkexec"];

/// Every tool `general.privilege_command` may name (#36). The last two are
/// never picked unasked.
pub(crate) const KNOWN: [&str; 5] = ["sudo", "doas", "pkexec", "sudo-rs", "run0"];

/// Will something in this plan ask for a password? Then one `sudo -v`
/// before the first step answers it for the whole run (2026-09-21).
///
/// A helper escalates on its own, so an AUR step needs a password without
/// being privileged. sudo only: `doas` and `pkexec` have no "authenticate
/// without running anything" that a later command then finds satisfied —
/// and no timestamp a keepalive could refresh either.
pub fn worth_priming(plan: &crate::model::ActionPlan, tool: Option<&str>) -> bool {
    tool == Some("sudo")
        && plan.steps.iter().any(|st| {
            super::skip_reason(st, tool).is_none()
                && (st.privileged || st.source_id.as_str() == "aur")
        })
}

/// The command that authenticates without running anything, so the one prompt
/// of the run happens where the reader is looking: before the first step,
/// rather than deep inside a build's output.
pub fn prime_command() -> Vec<String> {
    vec!["sudo".to_string(), "-v".to_string()]
}

/// The step to lock sudo again after: the last one that needs it, when more
/// updates follow. Those can run third-party build scripts in the same
/// terminal. A hook can need sudo too, whatever it is.
pub fn lock_after(plan: &crate::model::ActionPlan, tool: Option<&str>) -> Option<usize> {
    use crate::model::ActionKind::{PostHook, PreHook, Restart, Update};
    if !worth_priming(plan, tool) {
        return None;
    }
    let runs = |st: &&crate::model::ActionStep| super::skip_reason(st, tool).is_none();
    let last = plan.steps.iter().rposition(|st| {
        runs(&st)
            && (st.privileged
                || st.source_id.as_str() == "aur"
                || matches!(st.kind, PreHook | PostHook | Restart))
    })?;
    plan.steps[last + 1..]
        .iter()
        .filter(runs)
        .any(|st| st.kind == Update)
        .then_some(last)
}

/// The commands of an install that `sudo -k` runs before: they run third-party
/// build scripts and need no root. Each of them, not only the first: a failed
/// lock must stop them all. Empty when nothing unlocked sudo.
pub fn locked_commands(plan: &crate::model::ActionPlan, tool: Option<&str>) -> Vec<Vec<String>> {
    if !worth_priming(plan, tool) {
        return Vec::new();
    }
    let open = |st: &&crate::model::ActionStep| {
        st.kind == crate::model::ActionKind::Install
            && !st.privileged
            && st.source_id.as_str() != "aur"
    };
    let steps = plan.steps.iter().filter(open);
    steps.map(|st| st.command.clone()).collect()
}

/// `sudo -k`: the next sudo in this terminal asks again.
pub fn lock() -> anyhow::Result<()> {
    let status = std::process::Command::new("sudo").arg("-k").status()?;
    anyhow::ensure!(status.success(), "sudo could not be locked");
    Ok(())
}

/// Keeps the sudo timestamp warm while a run executes, and stops the moment
/// the run does.
///
/// The trade: while it runs, anything running as this user in this terminal
/// can use sudo without a prompt. It buys one thing: a long build no longer
/// strands the run on a second password prompt (paru escalates on its own and
/// is never run under sudo; decision 2026-07-12).
pub struct Keepalive {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Keepalive {
    /// Refresh every `interval` until dropped. `refresh` returns whether the
    /// timestamp could be refreshed without a prompt; the first failure ends
    /// the loop rather than repeating it — a system with
    /// `timestamp_timeout=0` prompts every time and cannot be kept warm, and
    /// looping there would be a subprocess a minute for nothing.
    pub fn start_with(interval: Duration, refresh: impl Fn() -> bool + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            // Wake often, act rarely: a sleeping thread that checks the flag
            // every 200ms stops with the run instead of up to `interval`
            // after it.
            let tick = Duration::from_millis(200);
            let mut waited = Duration::ZERO;
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(tick);
                waited += tick;
                if waited < interval {
                    continue;
                }
                waited = Duration::ZERO;
                if !refresh() {
                    tracing::info!("sudo timestamp could not be refreshed; keepalive stopping");
                    return;
                }
            }
        });
        Keepalive {
            stop,
            handle: Some(handle),
        }
    }

    /// The real thing: `sudo -n -v` refreshes the timestamp and never prompts,
    /// so a lost timestamp ends the loop instead of stealing the terminal.
    pub fn start(interval: Duration) -> Self {
        Self::start_with(interval, refresh)
    }
}

/// `sudo -n -v`: refresh this terminal's timestamp if it is still valid,
/// never prompt. `false` means the next sudo here would ask.
pub fn refresh() -> bool {
    std::process::Command::new("sudo")
        .args(["-n", "-v"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

impl Drop for Keepalive {
    /// Every exit path — success, failure, interrupt — goes through here,
    /// because the run owns the value.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// The configured tool if it is there, else the first candidate — the pure
/// core, with the PATH probe injected for hermetic tests.
pub fn pick(configured: &str, available: impl Fn(&str) -> bool) -> Option<&'static str> {
    let named = KNOWN.into_iter().find(|t| *t == configured.trim());
    named
        .into_iter()
        .chain(CANDIDATES)
        .find(|tool| available(tool))
}

/// Probe PATH for the privilege tool to use.
pub fn detect(config: &crate::config::Config) -> Option<&'static str> {
    let configured = config.general.privilege_command.trim();
    let tool = pick(configured, crate::providers::binary_on_path);
    if !configured.is_empty() && tool != Some(configured) {
        tracing::warn!(configured, using = ?tool, "configured privilege_command not found");
    }
    tool
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_in_spec_order() {
        assert_eq!(pick("", |_| true), Some("sudo"));
        assert_eq!(pick("", |t| t != "sudo"), Some("doas"));
        assert_eq!(pick("", |t| t == "pkexec"), Some("pkexec"));
        assert_eq!(pick("", |_| false), None);
    }

    #[test]
    fn sudo_is_locked_after_the_last_step_that_needs_it() {
        use crate::model::{ActionKind, ActionPlan, ActionStep, SourceId};
        let step = |source: &str, privileged, kind| ActionStep {
            kind,
            source_id: SourceId(source.into()),
            label: source.into(),
            command: vec![source.into()],
            targets: Vec::new(),
            privileged,
            interactive: true,
            pacman_db: false,
            after: None,
        };
        let at = |steps: Vec<ActionStep>, tool| lock_after(&ActionPlan { steps }, tool);
        let pacman = || step("pacman", true, ActionKind::Update);
        let aur = || step("aur", false, ActionKind::Update);
        let cargo = || step("cargo", false, ActionKind::Update);
        let hook = || step("post-hook", false, ActionKind::PostHook);
        assert_eq!(at(vec![pacman(), aur(), cargo()], Some("sudo")), Some(1));
        assert_eq!(at(vec![pacman(), cargo()], Some("sudo")), Some(0));
        assert_eq!(at(vec![pacman(), aur()], Some("sudo")), None, "none after");
        let restart = || step("post-hook", false, ActionKind::Restart);
        assert_eq!(
            at(vec![pacman(), restart(), cargo()], Some("sudo")),
            Some(1)
        );
        assert_eq!(at(vec![cargo()], Some("sudo")), None, "never unlocked");
        assert_eq!(at(vec![pacman(), cargo()], Some("doas")), None);
        assert_eq!(
            at(vec![pacman(), cargo(), hook()], Some("sudo")),
            None,
            "a post-hook would ask again"
        );
    }

    #[test]
    fn an_install_locks_sudo_before_what_needs_none() {
        use crate::model::{ActionKind, ActionPlan, ActionStep, SourceId};
        let step = |source: &str, privileged| ActionStep {
            kind: ActionKind::Install,
            source_id: SourceId(source.into()),
            label: source.into(),
            command: vec![source.into()],
            targets: Vec::new(),
            privileged,
            interactive: true,
            pacman_db: false,
            after: None,
        };
        let steps = vec![
            step("pacman", true),
            step("aur", false),
            step("npm", false),
            step("uv", false),
        ];
        let plan = ActionPlan { steps };
        assert_eq!(locked_commands(&plan, Some("sudo")), [["npm"], ["uv"]]);
        assert!(locked_commands(&plan, Some("doas")).is_empty());
        let only = ActionPlan {
            steps: vec![step("npm", false)],
        };
        assert!(locked_commands(&only, Some("sudo")).is_empty());
    }

    #[test]
    fn the_loop_refreshes_until_dropped() {
        use std::sync::atomic::AtomicUsize;
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let keepalive = Keepalive::start_with(Duration::from_millis(200), move || {
            seen.fetch_add(1, Ordering::Relaxed);
            true
        });
        std::thread::sleep(Duration::from_millis(700));
        drop(keepalive); // joins the thread
        let after_drop = calls.load(Ordering::Relaxed);
        assert!(
            after_drop >= 2,
            "expected repeated refreshes, got {after_drop}"
        );
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(
            calls.load(Ordering::Relaxed),
            after_drop,
            "the loop kept running after the run ended"
        );
    }

    #[test]
    fn a_refusal_ends_the_loop_rather_than_repeating_it() {
        use std::sync::atomic::AtomicUsize;
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        // timestamp_timeout=0: every refresh needs a password, so `sudo -n -v`
        // always fails.
        let keepalive = Keepalive::start_with(Duration::from_millis(200), move || {
            seen.fetch_add(1, Ordering::Relaxed);
            false
        });
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "one failure is the answer; repeating it is noise"
        );
        drop(keepalive);
    }

    #[test]
    fn a_configured_tool_wins_only_when_it_is_known_and_there() {
        assert_eq!(pick("run0", |_| true), Some("run0"));
        assert_eq!(pick(" doas ", |_| true), Some("doas"));
        assert_eq!(pick("run0", |t| t != "run0"), Some("sudo"), "not installed");
        assert_eq!(
            pick("rm", |_| true),
            Some("sudo"),
            "never an unknown program"
        );
        assert_eq!(pick("", |t| t == "run0"), None, "run0 only when asked for");
    }

    #[test]
    fn detect_finds_a_tool_on_a_normal_system() {
        // Dev machines running this suite have at least one of the three;
        // the assertion is only that probing PATH does not panic.
        let _ = detect(&crate::config::Config::default());
    }
}
