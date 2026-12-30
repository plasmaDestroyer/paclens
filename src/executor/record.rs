//! One line per run in the update log: who asked for what, the commands, and
//! what came of it (design §13, 2026-12-30). A log and nothing else: what is
//! installed is never read from here.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{ExecutionReport, StepStatus};
use crate::analyzer::history::{self, EventKind};
use crate::format::one_line;
use crate::model::{ActionKind, ActionPlan};

/// In front of the JSON on its line.
pub const PREFIX: &str = "run: ";
/// A first upgrade in a year can change a thousand packages.
const MOST_CHANGES: usize = 200;

/// What was asked, and by whom.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Asked {
    /// The command line paclens was started with.
    pub command: String,
    /// What the caller calls itself: a claim, not proof.
    pub by: Option<String>,
    pub reason: Option<String>,
    /// Nobody was there.
    pub unattended: bool,
    /// Packages as `install` takes them, or whole sources.
    pub ids: Vec<String>,
}

impl Asked {
    /// From this process's own arguments.
    pub fn here() -> Self {
        let mut args: Vec<String> = std::env::args().skip(1).collect();
        // What full auto tells the run it starts is nobody's request.
        if let Some(i) = args.iter().position(|a| a == "--auto-session") {
            args.truncate(i);
        }
        args.insert(0, "paclens".into());
        Self {
            command: one_line(&crate::format::display_command(&args), 1000),
            ..Self::default()
        }
    }

    /// `says it is claude: needed for the tests`, or nothing to say.
    pub fn who(&self) -> Option<String> {
        let by = self.by.as_ref().map(|by| format!("says it is {by}"));
        match (by, &self.reason) {
            (Some(by), Some(reason)) => Some(format!("{by}: {reason}")),
            (None, Some(reason)) => Some(format!("reason given: {reason}")),
            (by, None) => by,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub source: String,
    pub name: String,
    /// `None`: it was not there before.
    pub from: Option<String>,
    /// `None`: it is gone.
    pub to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub label: String,
    pub command: String,
    pub result: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub started: DateTime<Utc>,
    pub ended: DateTime<Utc>,
    #[serde(flatten)]
    pub asked: Asked,
    pub steps: Vec<Step>,
    /// What changed while it ran, where versions are known: pacman and the AUR
    /// helper log theirs.
    pub changed: Vec<Change>,
    /// Changes left out of the list.
    pub more: usize,
    pub result: String,
}

impl Record {
    /// A run that ended before its first step.
    pub fn refused(started: DateTime<Utc>, asked: Asked, why: &str) -> Self {
        Self {
            started,
            ended: Utc::now(),
            asked,
            steps: Vec::new(),
            changed: Vec::new(),
            more: 0,
            result: one_line(why, 300),
        }
    }

    pub fn of(
        started: DateTime<Utc>,
        mut asked: Asked,
        plan: &ActionPlan,
        report: &ExecutionReport,
        tool: Option<&str>,
        result: String,
    ) -> Self {
        if asked.ids.is_empty() {
            asked.ids = ids(plan);
        }
        let steps = plan.steps.iter().zip(&report.steps);
        let steps = steps.map(|(step, end)| Step {
            label: step.label.clone(),
            command: crate::format::display_command(&super::effective_command(step, tool)),
            result: match &end.status {
                StepStatus::Succeeded => "done".into(),
                StepStatus::Failed { detail } => one_line(&format!("failed: {detail}"), 300),
                StepStatus::Skipped { reason } => format!("skipped: {reason}"),
            },
        });
        Self {
            steps: steps.collect(),
            result,
            ..Self::refused(started, asked, "")
        }
    }

    pub fn add(&mut self, changes: Vec<Change>) {
        self.changed.extend(changes);
        self.more += self.changed.len().saturating_sub(MOST_CHANGES);
        self.changed.truncate(MOST_CHANGES);
    }
}

/// What a plan is about: its packages where it names them, else its sources.
pub fn ids(plan: &ActionPlan) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for step in &plan.steps {
        if matches!(
            step.kind,
            ActionKind::PreHook | ActionKind::PostHook | ActionKind::Restart
        ) {
            continue;
        }
        let source = &step.source_id;
        let named = step.targets.iter().map(|t| format!("{source}:{t}"));
        let whole = step.targets.is_empty().then(|| source.to_string());
        for id in named.chain(whole) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// The changes in a piece of pacman's log. It does not say which came from
/// the AUR.
pub fn alpm_changes(log: &str) -> Vec<Change> {
    let events = log
        .lines()
        .filter_map(history::split_line)
        .filter_map(|(at, rest)| history::parse_event(at, rest));
    let changes = events.map(|e| match e.kind {
        EventKind::Removed => (e.name, e.to, None),
        _ => (e.name, e.from, e.to),
    });
    let changes = changes.map(|(name, from, to)| Change {
        source: "pacman".into(),
        name,
        from,
        to,
    });
    changes.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_is_quoted_never_vouched_for() {
        let asked = |by: Option<&str>, reason: Option<&str>| {
            let asked = Asked {
                by: by.map(String::from),
                reason: reason.map(String::from),
                ..Asked::default()
            };
            asked.who()
        };
        assert_eq!(
            asked(Some("claude"), Some("for the tests")).unwrap(),
            "says it is claude: for the tests"
        );
        assert_eq!(asked(Some("codex"), None).unwrap(), "says it is codex");
        assert_eq!(asked(None, Some("why")).unwrap(), "reason given: why");
        assert_eq!(asked(None, None), None);
    }

    #[test]
    fn pacmans_log_gives_the_versions() {
        let log = "[2026-12-30T10:00:00+0530] [ALPM] upgraded a (1-1 -> 2-1)\n\
                   [2026-12-30T10:00:00+0530] [ALPM] installed b (3-1)\n\
                   [2026-12-30T10:00:00+0530] [ALPM] running 'x.hook'...\n\
                   [2026-12-30T10:00:00+0530] [ALPM] removed c (4-1)\n";
        let changes = alpm_changes(log);
        let seen: Vec<_> = changes
            .iter()
            .map(|c| (c.name.as_str(), c.from.as_deref(), c.to.as_deref()))
            .collect();
        assert_eq!(
            seen,
            [
                ("a", Some("1-1"), Some("2-1")),
                ("b", None, Some("3-1")),
                ("c", Some("4-1"), None)
            ]
        );
    }

    #[test]
    fn a_long_list_is_cut_and_says_so() {
        let mut record = Record::refused(Utc::now(), Asked::default(), "a\x1b[31m\nb");
        assert_eq!(record.result, "a [31m b");
        let change = alpm_changes("[2026-12-30T10:00:00+0530] [ALPM] installed b (3-1)\n");
        record.add(vec![change[0].clone(); MOST_CHANGES + 3]);
        assert_eq!((record.changed.len(), record.more), (MOST_CHANGES, 3));
    }
}
