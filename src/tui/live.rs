//! One run and what is known of it, with nothing drawn: what the desktop app
//! (`paclens-gui`) shows. The engine and the prompts are the dashboard's own.

use std::time::Instant;

pub use super::app::ExecView;
pub use super::dashboard::{Dashboard, Focus, Lane};
pub use super::exec::{ExecEvent, ExecSession};
pub use crate::cli::install::{Prepared, look, prepare, sources};
pub use crate::providers::search::{
    AurFacts, Found, Hit, facts, same_origin, same_program, searchable,
};

use crate::config::schema::Update;
use crate::model::{ActionKind, ActionPlan, ScanResult, SourceId};
use crate::update_view::model::PhaseKind;
use crate::{SystemCommandRunner, executor, planner, scanner};

/// How long a check before the start may take.
const CHECK_SECS: u64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Update,
    Install,
    Restart,
}

/// Packages and the versions they will have.
pub type Agreed = Vec<(String, String)>;

pub struct Live {
    session: Option<ExecSession>,
    pub view: ExecView,
    before: Option<scanner::Before>,
    update: Update,
    auto: bool,
    /// What the person said yes to: pacman's own question about exactly this
    /// needs no second answer. Gone once used.
    agreed: Agreed,
    /// The run itself broke, not a step of it.
    pub failed: Option<String>,
}

/// The dashboard's plan for the sources `on` lets through.
pub fn update_plan(
    scan: &ScanResult,
    update: &Update,
    auto: bool,
    tool: Option<&str>,
    on: impl Fn(&SourceId) -> bool,
) -> ActionPlan {
    let visible: Vec<_> = scan.visible_sources().map(|s| &s.id).collect();
    let plan = planner::plan_full_upgrade(scan, |id| visible.contains(&id) && on(id));
    let mut plan = planner::with_hooks(plan, update, tool);
    // The restart is a paclens command, and this program is not paclens.
    if update.restarts_itself(auto) && crate::providers::binary_on_path("paclens") {
        plan = planner::with_restarts(plan, tool, &[]);
        for step in &mut plan.steps {
            if step.kind == ActionKind::Restart {
                step.command[0] = "paclens".into();
            }
        }
    }
    plan
}

impl Live {
    /// Start `plan`, or say why it cannot. `size`: rows and columns of the
    /// output, for a pager that fills them.
    pub fn start(
        kind: Kind,
        plan: ActionPlan,
        scan: &ScanResult,
        settings: &Update,
        tool: Option<&str>,
        (auto, agreed): (bool, Agreed),
        size: (u16, u16),
    ) -> Result<Self, String> {
        Self::start_in(kind, plan, scan, settings, tool, (auto, agreed), size, None)
    }

    /// `logs`: where the run is recorded, for tests.
    #[allow(clippy::too_many_arguments)]
    fn start_in(
        kind: Kind,
        plan: ActionPlan,
        scan: &ScanResult,
        settings: &Update,
        tool: Option<&str>,
        (auto, agreed): (bool, Agreed),
        size: (u16, u16),
        logs: Option<std::path::PathBuf>,
    ) -> Result<Self, String> {
        if plan.is_empty() {
            return Err("nothing selected".into());
        }
        if executor::executable_steps(&plan, tool) == 0
            || (kind == Kind::Install && plan.requires_sudo() && tool.is_none())
        {
            return Err("no privilege tool found (sudo/doas/pkexec)".into());
        }
        let lock = scanner::probe_db_lock();
        if lock.blocks(&plan) {
            return Err(lock.explain(tool).unwrap_or_default());
        }
        super::preflight(&SystemCommandRunner::new(CHECK_SECS), &plan)?;
        let auto = auto && kind == Kind::Update;
        let mut update = match kind {
            Kind::Update => settings.clone(),
            // What needs no sudo runs where the password is not remembered.
            Kind::Install => Update {
                parallel: true,
                ..settings.for_removal()
            },
            Kind::Restart => settings.for_removal(),
        };
        // A second password prompt would strand a hands-free run.
        update.sudo_loop |= auto;
        let mut view = ExecView::new(size.0, size.1);
        view.dashboard = Some(Dashboard::new(&plan, scan, size.1, tool));
        let before = (kind != Kind::Restart).then(scanner::Before::now);
        let session = super::exec::start(plan, tool.map(String::from), size, logs, update.clone());
        Ok(Self {
            session: Some(session),
            view,
            before,
            update,
            auto,
            agreed,
            failed: None,
        })
    }

    pub fn board(&self) -> Option<&Dashboard> {
        self.view.dashboard.as_ref()
    }

    pub fn over(&self) -> bool {
        self.session.is_none()
    }

    /// Take what the run sent. True: something may look different now.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Some(session) = &self.session {
            let event = match session.events.try_recv() {
                Ok(event) => event,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    ExecEvent::Failed("the run stopped".into())
                }
            };
            changed = true;
            self.land(event);
        }
        if self.over() {
            return changed;
        }
        let now = Instant::now();
        let was = self.view.waiting;
        let answer = self.view.check_prompt(now, self.auto);
        if let (Some(asker), Some(session)) = (answer, &self.session) {
            session.say_yes(asker);
        }
        if self.auto && self.view.should_notify(now) {
            executor::full_auto::notify_waiting();
        }
        if self.focus() == Focus::Proceed && self.asks_only_what_was_agreed() {
            // Once, and only while pacman is the one that waits.
            self.agreed.clear();
            self.view.manual_input();
            if let Some(d) = &mut self.view.dashboard {
                d.answered();
            }
            if let Some(session) = &self.session {
                session.say_yes("pacman");
            }
        }
        changed || was != self.view.waiting
    }

    fn land(&mut self, event: ExecEvent) {
        let board = &mut self.view.dashboard;
        match event {
            ExecEvent::Prime(ready) => self.view.prime(ready),
            ExecEvent::Status(status, tails) => {
                if let Some(d) = board {
                    d.status(&status, tails);
                }
            }
            ExecEvent::Pacman(bytes) => {
                if let Some(d) = board {
                    d.feed(&bytes);
                }
            }
            ExecEvent::Bytes(bytes) => self.view.feed(&bytes),
            ExecEvent::Unanswered => self.view.leave_prompt(),
            ExecEvent::Step(_) | ExecEvent::Progress { .. } => {}
            ExecEvent::Done(report) => {
                self.view.finish(report);
                self.session = None;
                if let Some(before) = self.before.take()
                    && before.packages_changed()
                    && let Some(kernel) = scanner::read_running_kernel()
                    && let Some(note) = kernel.due()
                    && before.reboot_is_new(&kernel)
                {
                    executor::full_auto::notify_reboot(&self.update, &note);
                }
            }
            ExecEvent::Failed(why) => {
                self.failed = Some(why);
                self.session = None;
            }
        }
    }

    pub fn focus(&self) -> Focus {
        self.board().map_or(Focus::Watch, |d| d.focus)
    }

    /// pacman lists what it would do, and it is what was said yes to: not one
    /// package more, less, or at another version.
    fn asks_only_what_was_agreed(&self) -> bool {
        let Some(d) = self.board() else { return false };
        let mut asked: Agreed = Vec::new();
        for p in &d.run.packages {
            // A package that goes has no new version.
            let Some(new) = &p.new else { return false };
            asked.push((p.name.clone(), new.clone()));
        }
        same_set(asked, self.agreed.clone())
    }

    /// The line that waits for an answer.
    pub fn question(&mut self) -> String {
        let line = self.view.live_line();
        line.trim().trim_start_matches(":: ").to_string()
    }

    /// What the terminal shows now, without the empty end.
    pub fn output(&self) -> Vec<String> {
        let screen = self.view.parser.screen();
        let mut rows: Vec<String> = screen.rows(0, screen.size().1).collect();
        while rows.last().is_some_and(|r| r.trim().is_empty()) {
            rows.pop();
        }
        rows
    }

    /// All of it, with what has scrolled away: a question can be about a list
    /// longer than the terminal.
    pub fn everything(&mut self) -> Vec<String> {
        let screen = self.view.parser.screen_mut();
        let (height, width) = screen.size();
        let was = screen.scrollback();
        screen.set_scrollback(usize::MAX);
        let mut back = screen.scrollback();
        let mut rows: Vec<String> = Vec::new();
        while back > 0 {
            screen.set_scrollback(back);
            let take = back.min(height.into());
            rows.extend(screen.rows(0, width).take(take));
            back -= take;
        }
        screen.set_scrollback(0);
        rows.extend(self.output());
        self.view.parser.screen_mut().set_scrollback(was);
        rows
    }

    /// One key of the password, straight to sudo. Only the count stays here.
    pub fn password(&mut self, key: &[u8]) {
        let enter = key == b"\r";
        if let Some(d) = &mut self.view.dashboard {
            d.hidden = match key {
                b"\r" => 0,
                b"\x7f" => d.hidden.saturating_sub(1),
                _ => d.hidden + 1,
            };
        }
        if enter {
            self.answered();
        }
        if let Some(session) = &self.session {
            session.secret(key.to_vec());
        }
    }

    /// Answer pacman's own question.
    pub fn proceed(&mut self, yes: bool) {
        self.answered();
        if let Some(session) = &self.session {
            session.proceed(if yes { b"y\r" } else { b"n\r" }.to_vec());
        }
    }

    /// The question is over, so a second yes has nothing left to answer.
    fn answered(&mut self) {
        self.view.manual_input();
        if let Some(d) = &mut self.view.dashboard {
            d.answered();
        }
    }

    /// Keys for any other question, or a pager.
    pub fn keys(&mut self, bytes: &[u8]) {
        if bytes.ends_with(b"\r") {
            self.answered();
        } else {
            self.view.manual_input();
        }
        if let Some(session) = &self.session {
            session.forward(bytes.to_vec());
        }
    }

    /// Whether stopping now leaves the system as it was: not while pacman
    /// writes packages, its own step or one an AUR helper started. A restart
    /// goes on without us; stopping only ends the wait.
    pub fn can_stop(&self) -> bool {
        let Some(d) = self.board() else { return false };
        let active = d.foreground.and_then(|i| d.lanes.get(i));
        !self.over()
            && !match active {
                Some(l) if l.pacman => d.run.current().is_some_and(writes),
                _ => std::path::Path::new(crate::analyzer::dblock::LOCK_PATH).exists(),
            }
    }

    pub fn stop(&mut self) {
        // What pacman does now, not at the last frame.
        self.poll();
        if self.can_stop() {
            self.keys(b"\x03");
        }
    }
}

fn writes(phase: PhaseKind) -> bool {
    use PhaseKind::*;
    matches!(phase, PreHooks | Packages | PostHooks)
}

fn same_set(mut a: Agreed, mut b: Agreed) -> bool {
    a.sort();
    b.sort();
    !a.is_empty() && a == b
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::model::{ActionStep, Source, SourceKind};

    fn step(id: SourceId, kind: ActionKind, script: &str) -> ActionStep {
        ActionStep {
            label: id.0.clone(),
            source_id: id,
            kind,
            targets: vec!["x".into()],
            command: vec!["sh".into(), "-c".into(), script.into()],
            privileged: false,
            interactive: true,
            pacman_db: false,
            after: None,
        }
    }

    fn live(kind: Kind, logs: &str, steps: Vec<ActionStep>) -> Live {
        Live::start_in(
            kind,
            ActionPlan { steps },
            &ScanResult::empty(),
            &Update::default(),
            None,
            (false, Vec::new()),
            (24, 100),
            Some(std::env::temp_dir().join(format!("paclens-live-{logs}-{}", std::process::id()))),
        )
        .unwrap()
    }

    fn until(live: &mut Live, done: impl Fn(&Live) -> bool) {
        let end = Instant::now() + std::time::Duration::from_secs(10);
        while !done(live) {
            assert!(Instant::now() < end, "{:?}", live.output());
            live.poll();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn a_question_is_answered_and_the_run_ends() {
        let ask = "printf ':: Use it? [Y/n] '; read a; echo \"got $a\"";
        let mut run = live(
            Kind::Install,
            "ask",
            vec![step(SourceId::cargo(), ActionKind::Install, ask)],
        );
        until(&mut run, |r| r.focus() == Focus::Ask);
        assert_eq!(run.question(), "Use it? [Y/n]");
        run.keys(b"y\r");
        assert_eq!(run.focus(), Focus::Watch, "a second yes has no question");
        until(&mut run, Live::over);
        assert!(run.output().iter().any(|l| l == "got y"));
        assert_eq!(run.view.done.as_ref().unwrap().failed(), 0);
        assert!(!run.can_stop());
    }

    #[test]
    fn a_question_keeps_what_scrolled_away() {
        let ask = "seq 1 100; printf 'Go? [Y/n] '; read a";
        let mut run = live(
            Kind::Install,
            "long",
            vec![step(SourceId::cargo(), ActionKind::Install, ask)],
        );
        until(&mut run, |r| r.focus() == Focus::Ask);
        assert!(!run.output().iter().any(|l| l == "1"), "off the screen");
        let all = run.everything();
        let numbers: Vec<_> = all.iter().filter_map(|l| l.parse::<u32>().ok()).collect();
        assert_eq!(numbers, (1..=100).collect::<Vec<_>>());
        assert!(all.last().unwrap().starts_with("Go?"));
        run.keys(b"y\r");
        until(&mut run, Live::over);
    }

    #[test]
    fn stop_ends_the_run() {
        let mut run = live(
            Kind::Install,
            "stop",
            vec![step(SourceId::cargo(), ActionKind::Install, "sleep 30")],
        );
        until(&mut run, |r| {
            r.board().is_some_and(|d| d.foreground.is_some())
        });
        assert!(run.can_stop());
        // A ^C in the instant a command starts can get lost: press again.
        let end = Instant::now() + std::time::Duration::from_secs(10);
        while !run.over() && Instant::now() < end {
            run.stop();
            run.poll();
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(run.view.done.as_ref().unwrap().failed(), 1);
    }

    #[test]
    fn nothing_stops_pacman_while_it_writes() {
        assert!(writes(PhaseKind::Packages) && writes(PhaseKind::PostHooks));
        assert!(!writes(PhaseKind::Download) && !writes(PhaseKind::Plan));
    }

    #[test]
    fn only_the_same_packages_at_the_same_versions_were_agreed_to() {
        let set = |s: &[(&str, &str)]| -> Agreed {
            let own = |(a, b): &(&str, &str)| (a.to_string(), b.to_string());
            s.iter().map(own).collect()
        };
        let yes = set(&[("a", "1-1"), ("b", "2-1")]);
        assert!(same_set(set(&[("b", "2-1"), ("a", "1-1")]), yes.clone()));
        assert!(!same_set(set(&[("a", "1-1")]), yes.clone()));
        assert!(!same_set(set(&[("a", "1-1"), ("b", "2-2")]), yes.clone()));
        assert!(!same_set(
            set(&[("a", "1-1"), ("b", "2-1"), ("c", "1-1")]),
            yes
        ));
        assert!(!same_set(set(&[]), set(&[])), "no list, no answer");
    }

    #[test]
    fn a_plan_that_cannot_run_says_so() {
        let start = |steps| {
            Live::start(
                Kind::Install,
                ActionPlan { steps },
                &ScanResult::empty(),
                &Update::default(),
                None,
                (false, Vec::new()),
                (24, 80),
            )
            .err()
        };
        assert_eq!(start(Vec::new()).unwrap(), "nothing selected");
        let mut root = step(SourceId::pacman(), ActionKind::Install, "true");
        root.privileged = true;
        assert!(start(vec![root]).unwrap().contains("no privilege tool"));
    }

    #[test]
    fn an_npm_step_for_another_folder_does_not_start() {
        let mut npm = step(SourceId::npm(), ActionKind::Update, "true");
        npm.command = ["npm", "update", "-g", "--prefix", "/nowhere", "a"]
            .map(String::from)
            .into();
        let plan = ActionPlan { steps: vec![npm] };
        let runner = crate::providers::test_support::MockRunner::new();
        assert!(crate::tui::preflight(&runner, &plan).is_err());
        assert!(crate::tui::preflight(&runner, &ActionPlan { steps: vec![] }).is_ok());
    }

    #[test]
    fn the_update_plan_follows_the_picked_sources() {
        let mut scan = ScanResult::empty();
        scan.sources.push(Source {
            id: SourceId::pacman(),
            kind: SourceKind::Pacman,
            available: true,
            last_scanned: None,
            accurate_updates: true,
            scan_error: None,
        });
        let update = Update::default();
        let plan = update_plan(&scan, &update, false, Some("sudo"), |_| true);
        assert_eq!(plan.steps[0].command, ["pacman", "-Syu"]);
        assert!(update_plan(&scan, &update, false, Some("sudo"), |_| false).is_empty());
        // Hands-free: this test is not paclens, so it must not call itself.
        let auto = update_plan(&scan, &update, true, Some("sudo"), |_| true);
        let restart = auto.steps.iter().find(|s| s.kind == ActionKind::Restart);
        assert!(restart.is_none_or(|s| s.command[0] == "paclens"));
    }
}
