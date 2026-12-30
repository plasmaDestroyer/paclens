//! Who asks for a run, and what it would do: the parts `install` and `update`
//! share (design §13, 2026-12-30).

use serde::Serialize;

use crate::config::{Config, schema::RestartServices};
use crate::executor::{self, record::Asked};
use crate::format::{display_command, one_line};
use crate::model::{ActionKind, ActionPlan, ActionStep};

/// An agent that hands a command over signs it. A claim: anyone can type it.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct Caller {
    /// Who asks, when it is not you. Shown first, and kept in the log.
    #[arg(long, value_name = "NAME", value_parser = name)]
    pub by: Option<String>,
    /// Why. Shown first, and kept in the log.
    #[arg(long, value_name = "TEXT", value_parser = reason)]
    pub reason: Option<String>,
}

fn name(text: &str) -> Result<String, String> {
    said(text, 40)
}

fn reason(text: &str) -> Result<String, String> {
    said(text, 200)
}

fn said(text: &str, most: usize) -> Result<String, String> {
    let line = one_line(text, most);
    match line.is_empty() {
        true => Err("nothing in it can be shown".into()),
        false => Ok(line),
    }
}

impl Caller {
    pub fn asked(&self) -> Asked {
        Asked {
            by: self.by.clone(),
            reason: self.reason.clone(),
            ..Asked::here()
        }
    }

    /// The one command that does it, for a person to run.
    pub fn hand_over(&self, words: &[String], config: &Config) -> String {
        let mut argv = vec!["paclens".to_string()];
        argv.extend_from_slice(words);
        argv.extend(config.file_args());
        for (flag, value) in [("--by", &self.by), ("--reason", &self.reason)] {
            // One word, so that a value may begin with a dash.
            argv.extend(value.as_ref().map(|v| format!("{flag}={v}")));
        }
        display_command(&argv)
    }
}

/// Your own commands: they start without asking.
pub fn hook(step: &ActionStep) -> bool {
    matches!(step.kind, ActionKind::PreHook | ActionKind::PostHook)
}

/// Does the tool itself ask before it changes anything?
pub fn tool_asks(step: &ActionStep) -> bool {
    step.interactive && !hook(step) && step.kind != ActionKind::Restart
}

#[derive(Serialize)]
struct Step<'a> {
    label: &'a str,
    command: Vec<String>,
    root: bool,
    /// Not started as root, but calls sudo by itself: an AUR helper.
    calls_sudo: bool,
    /// The tool asks before it changes anything.
    tool_asks: bool,
    /// Runs at the same time as the others.
    beside: bool,
    cannot_run: Option<&'a str>,
}

/// Every command of a run, in order.
#[derive(Serialize)]
pub struct Preview<'a> {
    /// Runs before the steps, when one of them needs the password.
    authenticate: Option<Vec<String>>,
    /// Runs again and again meanwhile, so that sudo does not ask twice.
    keep_unlocked: Option<Vec<String>>,
    steps: Vec<Step<'a>>,
    /// What comes after the last step.
    afterwards: Option<&'static str>,
    /// Why nothing would run now.
    blocked: Option<&'a str>,
}

impl<'a> Preview<'a> {
    /// `keeps`: this run keeps sudo unlocked. `asks`: it ends with the
    /// question about services, if any are stale by then.
    pub fn of(
        plan: &'a ActionPlan,
        tool: Option<&str>,
        (parallel, keeps, asks): (bool, bool, bool),
        blocked: Option<&'a str>,
        config: &Config,
    ) -> Self {
        let authenticate = authenticate(plan, tool);
        let keeps = keeps && authenticate.is_some() && config.update.loop_interval().is_some();
        let steps = plan.steps.iter().map(|step| Step {
            label: &step.label,
            command: executor::effective_command(step, tool),
            root: step.privileged,
            calls_sudo: !step.privileged && step.source_id.as_str() == "aur",
            tool_asks: tool_asks(step),
            beside: parallel && executor::runs_in_background(step, tool),
            cannot_run: executor::skip_reason(step, tool),
        });
        let asks = asks
            && plan.steps.iter().any(|s| s.pacman_db)
            && config.update.restart_services() == RestartServices::Ask;
        Self {
            authenticate,
            keep_unlocked: keeps.then(|| ["sudo", "-n", "-v"].map(String::from).to_vec()),
            steps: steps.collect(),
            afterwards: asks.then_some(
                "lists services that still run replaced files (sudo -n checkservices) and asks before restarting any",
            ),
            blocked,
        }
    }
}

impl Preview<'_> {
    /// Nobody is there: sudo is asked inside each step, `way` says how.
    pub fn alone(&mut self, way: Option<&str>) {
        (self.authenticate, self.keep_unlocked) = (None, None);
        for step in self.steps.iter_mut().filter(|s| s.root) {
            step.command.splice(1..1, way.map(String::from));
        }
    }

    pub fn commands(&self) -> impl Iterator<Item = &[String]> {
        self.steps.iter().map(|s| s.command.as_slice())
    }
}

/// What asks for the password, once, before the first step.
pub fn authenticate(plan: &ActionPlan, tool: Option<&str>) -> Option<Vec<String>> {
    executor::sudo::worth_priming(plan, tool).then(executor::sudo::prime_command)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_callers_words_are_cleaned_and_quoted() {
        assert_eq!(name("claude\x1b[2J\n").unwrap(), "claude [2J");
        assert!(name(" \x07\u{200b}").is_err());
        assert_eq!(reason(&"x".repeat(500)).unwrap().chars().count(), 200);
        let caller = Caller {
            by: Some("claude".into()),
            reason: Some("--it's $HOME".into()),
        };
        let words = ["install", "pacman:extra/a"].map(String::from);
        assert_eq!(
            caller.hand_over(&words, &Config::default()),
            r"paclens install pacman:extra/a --by=claude '--reason=--it'\''s $HOME'"
        );
    }
}
