use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(crate) const CANDIDATES: [&str; 3] = ["sudo", "doas", "pkexec"];

/// What `general.privilege_command` may name. The last two are never picked unasked.
pub(crate) const KNOWN: [&str; 5] = ["sudo", "doas", "pkexec", "sudo-rs", "run0"];

/// An AUR helper escalates on its own. Only sudo can authenticate without running a command.
pub fn worth_priming(plan: &crate::model::ActionPlan, tool: Option<&str>) -> bool {
    tool == Some("sudo")
        && plan
            .steps
            .iter()
            .any(|st| super::skip_reason(st, tool).is_none() && (st.privileged || st.elevates()))
}

pub fn prime_command() -> Vec<String> {
    vec!["sudo".to_string(), "-v".to_string()]
}

/// Everything else runs third-party code and must not find sudo unlocked.
pub fn needed_by(step: &crate::model::ActionStep) -> bool {
    use crate::model::ActionKind::{PostHook, PreHook, Restart};
    step.privileged || step.elevates() || matches!(step.kind, PreHook | PostHook | Restart)
}

/// The step to lock sudo again after: later updates or installs can run third-party build scripts.
pub fn lock_after(plan: &crate::model::ActionPlan, tool: Option<&str>) -> Option<usize> {
    use crate::model::ActionKind::{Install, Update};
    if !worth_priming(plan, tool) {
        return None;
    }
    let runs = |st: &&crate::model::ActionStep| super::skip_reason(st, tool).is_none();
    let last = plan
        .steps
        .iter()
        .rposition(|st| runs(&st) && needed_by(st))?;
    plan.steps[last + 1..]
        .iter()
        .filter(runs)
        .any(|st| matches!(st.kind, Update | Install))
        .then_some(last)
}

/// While it runs, anything running as this user in this terminal can use sudo without a prompt.
pub struct Keepalive {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Keepalive {
    /// The first failure ends the loop: with `timestamp_timeout=0` sudo cannot be kept unlocked.
    pub fn start_with(interval: Duration, refresh: impl Fn() -> bool + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            // Short ticks, so the loop ends with the run and not up to `interval` later.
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

    pub fn start(interval: Duration) -> Self {
        Self::start_with(interval, refresh)
    }
}

/// Never prompts. `false` means the next sudo here would ask.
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
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub fn pick(configured: &str, available: impl Fn(&str) -> bool) -> Option<&'static str> {
    let named = KNOWN.into_iter().find(|t| *t == configured.trim());
    named
        .into_iter()
        .chain(CANDIDATES)
        .find(|tool| available(tool))
}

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
            system_db: false,
            after: None,
        };
        let at = |steps: Vec<ActionStep>, tool| lock_after(&ActionPlan { steps }, tool);
        let pacman = || step("pacman", true, ActionKind::Update);
        let aur = || ActionStep {
            system_db: true,
            ..step("aur", false, ActionKind::Update)
        };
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
        let install = |id, root| step(id, root, ActionKind::Install);
        assert_eq!(
            at(
                vec![install("pacman", true), install("flatpak", false)],
                Some("sudo")
            ),
            Some(0)
        );
        assert_eq!(at(vec![pacman(), cargo()], Some("doas")), None);
        assert_eq!(
            at(vec![pacman(), cargo(), hook()], Some("sudo")),
            None,
            "a post-hook would ask again"
        );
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
        drop(keepalive);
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
        // Only that probing PATH does not panic.
        let _ = detect(&crate::config::Config::default());
    }
}
