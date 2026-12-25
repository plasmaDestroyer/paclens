//! What the dashboard knows during one update. Only the worker can arm
//! password input. Terminal output can request a review, never authenticate.
use std::time::Instant;

use crate::executor::{ExecutionReport, StepStatus, full_auto};
use crate::model::{ActionPlan, ScanResult};
use crate::update_view::live::{LogTail, read_log};
use crate::update_view::{model::Run, screen::Settler};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Focus {
    Watch,
    Password,
    Proceed,
    Terminal,
}

pub struct Lane {
    pub source_id: crate::model::SourceId,
    pub name: String,
    /// As the terminal prints it above the step's output.
    pub command: String,
    pub pacman: bool,
    pub start: Option<Instant>,
    pub result: Option<StepStatus>,
    pub last: String,
}

pub struct Dashboard {
    pub focus: Focus,
    pub lanes: Vec<Lane>,
    pub foreground: Option<usize>,
    pub prime: bool,
    pub retry: bool,
    pub run: Run,
    pub pacman: Option<Instant>,
    screen: Settler,
    log: LogTail,
    pub offset: usize,
    pub notices: Vec<String>,
    pub error: Vec<String>,
    /// The terminal opened by itself, for this kind of question.
    pub opened: Option<&'static str>,
}

impl Dashboard {
    pub fn new(plan: &ActionPlan, scan: &ScanResult, cols: u16, tool: Option<&str>) -> Self {
        use crate::cli::history::{PACMAN_LOG, TAIL_BYTES, read_tail};
        let medians = read_tail(PACMAN_LOG.as_ref(), TAIL_BYTES)
            .map(|log| crate::update_view::medians::hook_medians(&log))
            .unwrap_or_default();
        let installed = scan
            .packages
            .iter()
            .filter(|p| p.source_id.as_str() == "pacman")
            .map(|p| (p.name.clone(), p.version.clone()))
            .collect();
        Self {
            focus: Focus::Watch,
            lanes: plan
                .steps
                .iter()
                .map(|s| Lane {
                    source_id: s.source_id.clone(),
                    name: s.label.clone(),
                    command: crate::format::display_command(&crate::executor::effective_command(
                        s, tool,
                    )),
                    pacman: crate::update_view::live::is_pacman_transaction(&s.command),
                    start: None,
                    last: String::new(),
                    result: crate::executor::skip_reason(s, tool)
                        .map(|why| StepStatus::Skipped { reason: why.into() }),
                })
                .collect(),
            foreground: None,
            prime: false,
            retry: false,
            run: Run::new("pacman", medians, installed),
            pacman: None,
            log: LogTail::open(PACMAN_LOG.as_ref()),
            screen: Settler::new(cols.max(20)),
            offset: 0,
            notices: Vec::new(),
            error: Vec::new(),
            opened: None,
        }
    }

    // Outer frame, footer, activity frame and three lines above the list.
    pub fn plan_rows(height: u16) -> usize {
        usize::from(height.saturating_sub(8).max(1))
    }

    pub fn scroll(&mut self, n: i16, height: u16) {
        let end = self
            .run
            .packages
            .len()
            .saturating_sub(Self::plan_rows(height));
        self.offset = self
            .offset
            .min(end)
            .saturating_add_signed(n.into())
            .min(end);
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let at = self.pacman.get_or_insert_with(Instant::now).elapsed();
        for line in self.screen.feed(bytes) {
            self.run.apply_line(&line, at);
        }
    }

    pub fn observe(&mut self) {
        if let Some(start) = self.pacman
            && self
                .foreground
                .and_then(|i| self.lanes.get(i))
                .is_some_and(|l| l.pacman)
        {
            read_log(&mut self.log, &mut self.run, &mut None, start.elapsed());
            self.run
                .observe_screen(&self.screen.tail(40), start.elapsed());
        }
    }

    pub fn status(&mut self, status: &str, tails: Vec<(usize, String)>) {
        self.foreground = super::exec::foreground(status);
        for line in status.lines() {
            let Some((index, state)) = line.split_once(' ') else {
                continue;
            };
            let Some(lane) = index
                .parse::<usize>()
                .ok()
                .and_then(|i| self.lanes.get_mut(i))
            else {
                continue;
            };
            if matches!(state, "running" | "background") {
                lane.start.get_or_insert_with(Instant::now);
            } else if let Some((_, code)) = super::exec::parse_status(line) {
                lane.result = Some(match code {
                    None => StepStatus::Skipped {
                        reason: crate::executor::DB_NOT_FINISHED.into(),
                    },
                    Some(0) => StepStatus::Succeeded,
                    Some(n) => StepStatus::Failed {
                        detail: format!("exit {n}"),
                    },
                });
            }
        }
        for (i, line) in tails {
            if let Some(lane) = self.lanes.get_mut(i) {
                lane.last = line;
            }
        }
    }

    pub fn field(&self, line: &str, alternate: bool) -> Option<Focus> {
        if alternate {
            return None;
        }
        if self.prime && line.starts_with("[sudo] password for ") && line.ends_with(':') {
            return Some(Focus::Password);
        }
        let plan = self
            .run
            .phases
            .iter()
            .find(|p| p.kind == crate::update_view::model::PhaseKind::Plan);
        (full_auto::routine_asker(line) == Some("pacman")
            && self
                .foreground
                .and_then(|i| self.lanes.get(i))
                .is_some_and(|l| l.pacman)
            && self.run.current() == Some(crate::update_view::model::PhaseKind::Plan)
            && !self.run.packages.is_empty()
            && plan
                .and_then(|p| p.total)
                .is_none_or(|n| n == self.run.packages.len())
            && self.screen.partial().trim_end() == line)
            .then_some(Focus::Proceed)
    }

    pub fn finish(&mut self, report: &ExecutionReport, contents: &str) {
        self.prime = false;
        self.focus = Focus::Watch;
        for (lane, step) in self.lanes.iter_mut().zip(&report.steps) {
            lane.result = Some(step.status.clone());
        }
        if let Some(start) = self.pacman
            && let Some(lane) = self.lanes.iter().find(|l| l.pacman)
        {
            self.run.finish(
                matches!(lane.result, Some(StepStatus::Succeeded)).then_some(0),
                start.elapsed(),
            );
        }
        if report.failed() > 0 || report.executed() == 0 {
            self.error = failure(contents);
        }
    }
}

/// The tool's own error and the reasons it prints under it, else its last
/// line. Only a line that starts as an error is one: cargo compiles
/// `thiserror`, and pacman ends with "Errors occurred".
fn failure(contents: &str) -> Vec<String> {
    let lines: Vec<&str> = contents.lines().map(str::trim).collect();
    let is_error = |l: &&str| {
        let l = l.to_ascii_lowercase();
        ["error:", "error[", "==> error", "-> error", "sudo:"]
            .iter()
            .any(|s| l.starts_with(s))
    };
    let Some(mut at) = lines.iter().rposition(is_error) else {
        let last = lines.iter().rev().find(|l| {
            !l.is_empty() && !l.starts_with("::") && !l.starts_with("[sudo] password for ")
        });
        return last.map(|l| l.to_string()).into_iter().collect();
    };
    while at > 0 && is_error(&lines[at - 1]) {
        at -= 1;
    }
    let ends = |l: &&&str| {
        l.is_empty()
            || l.starts_with("Errors occurred")
            || l.contains(" skipped — ")
            || l.starts_with(":: waiting for")
    };
    let block = lines[at..].iter().take_while(|l| !ends(l)).take(6);
    block.map(|l| l.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_the_tools_error_with_its_reasons() {
        let conflict = "installing\nerror: failed to commit transaction (conflicting files)\nfoo: /usr/bin/foo exists in filesystem\nErrors occurred, no packages were upgraded.\n:: paru -Syu skipped — pacman did not finish\n\n:: cargo install-update -a (ran in parallel)\n Compiling thiserror v2.0.1\n";
        assert_eq!(
            failure(conflict),
            [
                "error: failed to commit transaction (conflicting files)",
                "foo: /usr/bin/foo exists in filesystem"
            ]
        );
        let depends = "error: failed to prepare transaction (could not satisfy dependencies)\n:: installing a (2-1) breaks dependency b\n";
        assert_eq!(failure(depends).len(), 2);
        let sudo = "[sudo] password for me:\nsudo: 3 incorrect password attempts\n";
        assert_eq!(failure(sudo), ["sudo: 3 incorrect password attempts"]);
        assert_eq!(failure("Compiling thiserror\nkilled\n"), ["killed"]);
        assert!(failure("").is_empty());
    }
}
