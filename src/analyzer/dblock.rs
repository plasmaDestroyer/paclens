//! The lock's age is not used: `btime` moves when the clock is set after boot.

use crate::model::{ActionPlan, Confidence};

pub const LOCK_PATH: &str = "/var/lib/pacman/db.lck";

/// Not the AUR helpers: only their pacman child takes the lock.
const RUNS: &[&str] = &["pacman", "pacman-static"];
/// These stay up while idle, so one running does not prove it holds the lock.
const DAEMONS: &[&str] = &["pamac-daemon", "packagekitd"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockProc {
    pub pid: u32,
    pub comm: String,
    /// Only ever true for a process whose `fd` directory we may read.
    pub holds: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum DbLock {
    Free,
    Held {
        pid: u32,
        name: String,
        confidence: Confidence,
    },
    #[serde(serialize_with = "serialize_stale")]
    Stale,
    /// Locked, but `hidepid` or a failed read of `/proc` hid the holder.
    Unknown,
}

// Staleness is inferred even with every process visible: absence is not proof.
fn serialize_stale<S: serde::Serializer>(serializer: S) -> Result<S::Ok, S::Error> {
    #[derive(serde::Serialize)]
    struct Stale {
        confidence: Confidence,
    }
    serde::Serialize::serialize(
        &Stale {
            confidence: Confidence::Inferred,
        },
        serializer,
    )
}

/// `visible`: other users' processes can be seen (no `hidepid`).
pub fn verdict(locked: bool, visible: bool, procs: &[LockProc]) -> DbLock {
    if !locked {
        return DbLock::Free;
    }
    let held = |p: &LockProc, confidence| DbLock::Held {
        pid: p.pid,
        name: p.comm.clone(),
        confidence,
    };
    if let Some(p) = procs.iter().find(|p| p.holds) {
        return held(p, Confidence::Confirmed);
    }
    for names in [RUNS, DAEMONS] {
        if let Some(p) = procs.iter().find(|p| names.contains(&p.comm.as_str())) {
            return held(p, Confidence::Inferred);
        }
    }
    if visible {
        DbLock::Stale
    } else {
        DbLock::Unknown
    }
}

impl DbLock {
    pub fn is_locked(&self) -> bool {
        !matches!(self, DbLock::Free)
    }

    pub fn blocks(&self, plan: &ActionPlan) -> bool {
        self.is_locked() && plan.steps.iter().any(|s| s.pacman_db)
    }

    pub fn label(&self) -> Option<String> {
        Some(match self {
            DbLock::Free => return None,
            // Hedge first: at 80 columns the row keeps about 21 characters,
            // and a cut hedge reads as fact.
            DbLock::Held {
                name,
                confidence: Confidence::Confirmed,
                ..
            } => format!("held by {name}"),
            DbLock::Held { name, .. } if DAEMONS.contains(&name.as_str()) => {
                format!("{name} or stale")
            }
            DbLock::Held { name, .. } => format!("likely {name}"),
            DbLock::Stale => "likely stale".into(),
            DbLock::Unknown => "unclear".into(),
        })
    }

    /// The `rm` is only text: paclens never removes the lock.
    /// Under 75 columns, because a cut-off `rm` is worse than none.
    pub fn explain(&self, tool: Option<&str>) -> Option<String> {
        Some(match self {
            DbLock::Free => return None,
            DbLock::Held {
                pid,
                name,
                confidence: Confidence::Confirmed,
            } => format!("pacman db locked by {name} (pid {pid}) — wait for it to finish"),
            DbLock::Held { pid, name, .. } if DAEMONS.contains(&name.as_str()) => {
                format!("pacman db locked; {name} (pid {pid}) may hold it, or it is stale")
            }
            DbLock::Held { pid, name, .. } => {
                format!("pacman db likely held by {name} (pid {pid}) — wait for it")
            }
            DbLock::Unknown => {
                "pacman db lock unclear — holder not identified; check package tools".into()
            }
            DbLock::Stale => format!(
                "pacman db likely stale; none running? {} rm {LOCK_PATH}",
                tool.unwrap_or("sudo")
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ActionKind, ActionStep, SourceId};

    fn proc(pid: u32, comm: &str, holds: bool) -> LockProc {
        LockProc {
            pid,
            comm: comm.into(),
            holds,
        }
    }

    fn held(pid: u32, name: &str, confidence: Confidence) -> DbLock {
        DbLock::Held {
            pid,
            name: name.into(),
            confidence,
        }
    }

    #[test]
    fn no_lock_file_is_free_whatever_runs() {
        assert_eq!(
            verdict(false, true, &[proc(7, "pacman", true)]),
            DbLock::Free
        );
        assert!(!DbLock::Free.is_locked());
        assert_eq!(DbLock::Free.label(), None);
        assert_eq!(DbLock::Free.explain(None), None);
    }

    #[test]
    fn an_open_descriptor_names_the_holder_outright() {
        let procs = [proc(7, "pacman", false), proc(42, "pamac-daemon", true)];
        let v = verdict(true, true, &procs);
        assert_eq!(v, held(42, "pamac-daemon", Confidence::Confirmed));
        assert_eq!(v.label().as_deref(), Some("held by pamac-daemon"));
    }

    #[test]
    fn any_process_holding_the_descriptor_counts_not_just_known_names() {
        let v = verdict(true, true, &[proc(9, "my-alpm-tool", true)]);
        assert_eq!(v, held(9, "my-alpm-tool", Confidence::Confirmed));
    }

    #[test]
    fn a_running_locker_likely_holds_it() {
        let procs = [proc(3, "bash", false), proc(4242, "pacman", false)];
        let v = verdict(true, true, &procs);
        assert_eq!(v, held(4242, "pacman", Confidence::Inferred));
        assert_eq!(v.label().as_deref(), Some("likely pacman"));
    }

    #[test]
    fn a_running_locker_is_named_even_when_other_processes_are_hidden() {
        let v = verdict(true, false, &[proc(4242, "pacman", false)]);
        assert_eq!(v, held(4242, "pacman", Confidence::Inferred));
    }

    #[test]
    fn a_running_pacman_outranks_an_idle_daemon() {
        let procs = [proc(10, "packagekitd", false), proc(4242, "pacman", false)];
        assert_eq!(
            verdict(true, true, &procs),
            held(4242, "pacman", Confidence::Inferred)
        );
    }

    #[test]
    fn a_daemon_alone_may_hold_it_and_the_lock_may_be_stale() {
        let v = verdict(true, true, &[proc(10, "packagekitd", false)]);
        assert_eq!(v, held(10, "packagekitd", Confidence::Inferred));
        assert_eq!(v.label().as_deref(), Some("packagekitd or stale"));
        let text = v.explain(None).unwrap_or_default();
        assert!(text.contains("may hold it, or it is stale"), "{text}");
        assert!(!text.contains("wait for it"), "{text}");
    }

    #[test]
    fn every_label_fits_the_80_column_row() {
        for lock in [
            held(1_234_567, "pamac-daemon", Confidence::Confirmed),
            held(1_234_567, "pamac-daemon", Confidence::Inferred),
            held(1_234_567, "pacman-static", Confidence::Inferred),
            DbLock::Stale,
            DbLock::Unknown,
        ] {
            let label = lock.label().unwrap_or_default();
            assert!(label.chars().count() <= 21, "{label}");
        }
    }

    #[test]
    fn each_known_locker_is_recognised() {
        for name in RUNS.iter().chain(DAEMONS) {
            let v = verdict(true, true, &[proc(1, name, false)]);
            assert!(matches!(v, DbLock::Held { .. }), "{name} not recognised");
        }
    }

    #[test]
    fn an_aur_helper_alone_is_not_blamed() {
        let procs = [proc(5, "paru", false), proc(6, "yay", false)];
        let v = verdict(true, true, &procs);
        assert_eq!(v, DbLock::Stale);
        assert_eq!(v.label().as_deref(), Some("likely stale"));
    }

    #[test]
    fn nothing_found_among_visible_processes_is_likely_stale() {
        let v = verdict(true, true, &[proc(1, "systemd", false)]);
        assert_eq!(v, DbLock::Stale);
    }

    #[test]
    fn nothing_found_with_processes_hidden_is_unknown_not_stale() {
        let v = verdict(true, false, &[proc(2000, "zsh", false)]);
        assert_eq!(v, DbLock::Unknown);
        assert_eq!(v.label().as_deref(), Some("unclear"));
        let text = v.explain(Some("sudo")).unwrap_or_default();
        assert!(text.contains("not identified"), "{text}");
        assert!(!text.contains("rm "), "{text}");
    }

    #[test]
    fn the_stale_explanation_suggests_the_rm_as_text_under_the_tool() {
        let text = DbLock::Stale.explain(Some("doas")).unwrap_or_default();
        assert!(text.contains("likely stale"), "{text}");
        assert!(
            text.starts_with("pacman db likely stale; none running?"),
            "{text}"
        );
        assert!(text.ends_with("doas rm /var/lib/pacman/db.lck"), "{text}");
        let text = DbLock::Stale.explain(None).unwrap_or_default();
        assert!(text.ends_with("sudo rm /var/lib/pacman/db.lck"), "{text}");
    }

    #[test]
    fn a_held_lock_says_wait_and_never_suggests_removing_it() {
        for confidence in [Confidence::Confirmed, Confidence::Inferred] {
            let text = held(4242, "pacman", confidence)
                .explain(Some("sudo"))
                .unwrap_or_default();
            assert!(text.contains("pacman (pid 4242)"), "{text}");
            assert!(text.contains("wait for it"), "{text}");
            assert!(!text.contains("rm "), "{text}");
        }
    }

    #[test]
    fn every_sentence_fits_an_80_column_flash() {
        // One space each side inside a 76-column slot.
        let all = [
            held(1_234_567, "pamac-daemon", Confidence::Confirmed),
            held(1_234_567, "pamac-daemon", Confidence::Inferred),
            held(1_234_567, "pacman-static", Confidence::Inferred),
            // comm is at most 15 bytes.
            held(4_194_304, "123456789012345", Confidence::Confirmed),
            DbLock::Stale,
            DbLock::Unknown,
        ];
        for (lock, tool) in all
            .iter()
            .flat_map(|l| ["sudo", "doas", "pkexec"].map(|t| (l, t)))
        {
            let text = lock.explain(Some(tool)).unwrap_or_default();
            assert!(
                text.chars().count() <= 74,
                "{} > 74: {text}",
                text.chars().count()
            );
        }
    }

    #[test]
    fn only_the_inferred_holder_is_hedged() {
        let sure = held(1, "pacman", Confidence::Confirmed)
            .explain(None)
            .unwrap_or_default();
        let guess = held(1, "pacman", Confidence::Inferred)
            .explain(None)
            .unwrap_or_default();
        assert!(!sure.contains("likely"), "{sure}");
        assert!(guess.contains("likely held by"), "{guess}");
    }

    fn step(pacman_db: bool) -> ActionStep {
        ActionStep {
            source_id: SourceId::flatpak(),
            kind: ActionKind::Update,
            targets: vec![],
            command: vec!["x".into()],
            label: "x".into(),
            privileged: false,
            interactive: false,
            pacman_db,
            after: None,
        }
    }

    #[test]
    fn only_a_plan_that_takes_the_lock_is_blocked() {
        let plan = |steps| ActionPlan { steps };
        let with = plan(vec![step(false), step(true)]);
        let without = plan(vec![step(false)]);
        for lock in [
            DbLock::Stale,
            DbLock::Unknown,
            held(1, "pacman", Confidence::Inferred),
        ] {
            assert!(lock.blocks(&with), "{lock:?}");
            assert!(
                !lock.blocks(&without),
                "{lock:?} blocked a flatpak-only plan"
            );
        }
        assert!(!DbLock::Free.blocks(&with));
    }
}
