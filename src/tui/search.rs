//! The search screen (`/`): every source at once, marked packages from any of
//! them, installed by the tool that owns each (design §13, 2026-12-27).

use std::collections::HashMap;
use std::sync::mpsc;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Padding, Paragraph, Row, Table, TableState};

use super::app::App;
use super::dashboard::Dashboard;
use super::draw::{
    bottom_line, command_lines, draw_title, focus_pane, keys_line, link_panes, title_rows,
    wrap_lines,
};
use super::input::Action;
use super::theme::Theme;
use crate::cli::install::{Prepared, behind, from, look, prepare};
use crate::executor::{ExecutionReport, StepStatus};
use crate::model::{ActionPlan, ScanResult, SourceId};
use crate::providers::CommandRunner;
use crate::providers::search::{self, Found, Hit};
use crate::scanner;

/// cargo and npm are asked for this many: a full answer has more behind it.
const CUT_AT: usize = 20;

struct Answer {
    scan: ScanResult,
    found: Result<Found, String>,
    facts: HashMap<String, Vec<(String, String)>>,
}

pub struct SearchView {
    /// The sources here, for the search and the install.
    pub scan: ScanResult,
    pub typing: bool,
    /// Updates pacman knew of when the commands were made.
    pub pending: usize,
    query: String,
    /// What the results are for.
    asked: String,
    job: Option<mpsc::Receiver<Answer>>,
    found: Found,
    error: Option<String>,
    facts: HashMap<String, Vec<(String, String)>>,
    /// 0 is every source.
    source: usize,
    cursor: usize,
    marks: Vec<Hit>,
    /// The commands being made for `i`.
    pub check: Option<Check>,
}

/// Making the commands asks pacman, which can take a while.
pub struct Check {
    /// Or the source whose packages would come from somewhere else now.
    made: mpsc::Receiver<Result<anyhow::Result<Prepared>, SourceId>>,
    /// The commands were on screen when `i` was pressed.
    run: bool,
}

impl SearchView {
    pub fn new(scan: ScanResult) -> Self {
        Self {
            scan,
            typing: true,
            pending: 0,
            query: String::new(),
            asked: String::new(),
            job: None,
            found: Found::default(),
            error: None,
            facts: HashMap::new(),
            source: 0,
            cursor: 0,
            marks: Vec::new(),
            check: None,
        }
    }

    /// Make the commands for what is picked; false when nothing is.
    pub fn prepare<R: CommandRunner>(
        &mut self,
        runner: impl FnOnce() -> R + Send + 'static,
        update: crate::config::schema::Update,
        tool: Option<String>,
        run: bool,
    ) -> bool {
        let (picks, scan) = (self.picks(), self.scan.clone());
        if picks.is_empty() {
            return false;
        }
        let (tx, made) = mpsc::channel();
        std::thread::spawn(move || {
            let runner = runner();
            let made = prepare(&runner, &scan, &picks, false, &update, tool.as_deref());
            // A mark can be older than the settings of its tool. Asked last:
            // pacman can take a while, and they can change meanwhile.
            let made = search::same_origin(&runner, &picks).map(|()| made);
            let _ = tx.send(made);
        });
        self.check = Some(Check { made, run });
        true
    }

    /// The commands once they are made, and whether they may run at once.
    pub fn checked(&mut self) -> Option<(anyhow::Result<Prepared>, bool)> {
        let check = self.check.as_ref()?;
        let made = match check.made.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("the check stopped, try again"))
            }
            Ok(Ok(made)) => made,
            Ok(Err(id)) => {
                // Its rows may be gone, so nobody could unmark them.
                self.marks.retain(|m| m.source != id);
                Err(anyhow::anyhow!(
                    "{id} may install from somewhere else now: unmarked, search again"
                ))
            }
        };
        let run = check.run;
        self.check = None;
        Some((made, run))
    }

    pub fn start_typing(&mut self) {
        self.query.clear();
        self.typing = true;
    }

    /// A key in the search field. True: leave the screen.
    pub fn edit<R: CommandRunner>(
        &mut self,
        action: Action,
        runner: impl FnOnce() -> R + Send + 'static,
    ) -> bool {
        match action {
            Action::FilterChar(c) => self.query.push(c),
            Action::FilterBackspace => {
                self.query.pop();
            }
            Action::FilterAccept if !self.query.trim().is_empty() => {
                self.asked = self.query.trim().to_string();
                self.ask(runner);
            }
            Action::FilterCancel => {
                if self.job.is_none() && self.found.hits.is_empty() {
                    return true;
                }
                self.typing = false;
            }
            _ => {}
        }
        false
    }

    fn ask<R: CommandRunner>(&mut self, runner: impl FnOnce() -> R + Send + 'static) {
        self.typing = false;
        self.error = None;
        let (tx, rx) = mpsc::channel();
        let (words, mut scan) = (self.asked.clone(), self.scan.clone());
        std::thread::spawn(move || {
            let runner = runner();
            if scan.sources.iter().any(|s| s.id == SourceId::npm()) {
                scanner::check_npm(&mut scan, &runner);
            }
            let found =
                look(&runner, &scan, &Default::default(), &words).map_err(|e| format!("{e:#}"));
            let facts = found
                .as_ref()
                .map(|f| search::facts(&runner, &f.hits))
                .unwrap_or_default();
            // Nobody listens any more when a newer search replaced this one.
            let _ = tx.send(Answer { scan, found, facts });
        });
        self.job = Some(rx);
    }

    /// Take the answer when it is there.
    pub fn land(&mut self) {
        let Some(job) = &self.job else { return };
        match job.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("the search stopped, try again".into());
            }
            Ok(answer) => {
                self.scan = answer.scan;
                self.facts = answer.facts;
                (self.source, self.cursor) = (0, 0);
                match answer.found {
                    Ok(found) => {
                        // Installed since it was marked: done.
                        let here = |m: &Hit| {
                            let same = |h: &&Hit| h.id() == m.id();
                            found.hits.iter().find(same).is_some_and(|h| h.installed)
                        };
                        self.marks.retain(|m| !here(m));
                        self.found = found;
                    }
                    Err(why) => {
                        self.found = Found::default();
                        self.error = Some(why);
                    }
                }
            }
        }
        self.job = None;
        // Nothing to move through: the next key is the next search.
        self.typing |= self.found.hits.is_empty();
    }

    /// An install ended: what a source did not finish stays marked. Look
    /// again, so what is installed now says so.
    pub fn installed<R: CommandRunner>(
        &mut self,
        report: &ExecutionReport,
        runner: impl FnOnce() -> R + Send + 'static,
    ) {
        self.marks.retain(|m| {
            let mut steps = report.steps.iter().filter(|s| s.source_id == m.source);
            steps.any(|s| s.status != StepStatus::Succeeded)
        });
        self.ask(runner);
    }

    fn sources(&self) -> Vec<&SourceId> {
        self.scan
            .sources
            .iter()
            .filter(|s| s.available && search::searchable(&s.kind))
            .map(|s| &s.id)
            .collect()
    }

    fn selected_source(&self) -> Option<&SourceId> {
        self.sources().get(self.source.checked_sub(1)?).copied()
    }

    pub fn next_source(&mut self, delta: i32) {
        let last = self.sources().len();
        self.source = self.source.saturating_add_signed(delta as isize).min(last);
        self.cursor = 0;
    }

    fn shown(&self) -> Vec<&Hit> {
        let only = self.selected_source();
        self.found
            .hits
            .iter()
            .filter(|h| only.is_none_or(|id| &h.source == id))
            .collect()
    }

    pub fn move_by(&mut self, delta: i32) {
        let last = self.shown().len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(delta as isize).min(last);
    }

    fn current(&self) -> Option<&Hit> {
        self.shown().get(self.cursor).copied()
    }

    /// Mark or unmark the package under the cursor; why not, if not.
    pub fn mark(&mut self) -> Option<String> {
        if self.job.is_some() {
            return None;
        }
        let hit = self.current()?.clone();
        if hit.installed {
            return Some(format!("{} is already installed", hit.name));
        }
        match self.marks.iter().position(|m| m.id() == hit.id()) {
            Some(at) => drop(self.marks.remove(at)),
            None => self.marks.push(hit),
        }
        None
    }

    /// What `i` installs: the marked ones, or the one under the cursor.
    pub fn picks(&self) -> Vec<Hit> {
        if self.typing || self.job.is_some() {
            return Vec::new();
        }
        if !self.marks.is_empty() {
            return self.marks.clone();
        }
        let one = self.current().filter(|h| !h.installed);
        one.cloned().into_iter().collect()
    }

    /// How many a source has, `+` where it was not asked for all.
    fn count(&self, id: Option<&SourceId>) -> String {
        let of = |id: &SourceId| self.found.hits.iter().filter(|h| &h.source == id).count();
        let cut =
            |id: &SourceId| [SourceId::cargo(), SourceId::npm()].contains(id) && of(id) >= CUT_AT;
        let (n, more) = match id {
            Some(id) => (of(id), cut(id)),
            None => (
                self.found.hits.len(),
                self.sources().into_iter().any(cut) || !self.found.failed.is_empty(),
            ),
        };
        format!("{n}{}", if more { "+" } else { "" })
    }

    fn failure(&self) -> Option<&str> {
        let id = self.selected_source()?;
        let failed = self.found.failed.iter().find(|(f, _)| f == id);
        failed.map(|(_, why)| why.trim())
    }
}

/// Returns the plan whose commands are all on screen: what `i` may run.
pub fn draw(frame: &mut Frame, area: Rect, app: &App, view: &SearchView) -> Option<ActionPlan> {
    let t = &app.theme;
    let [_, body, footer] = Layout::vertical([
        Constraint::Length(title_rows(area, t)),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let mut news = Line::styled("Search", t.focus);
    if !view.marks.is_empty() {
        news.push_span(Span::styled(
            format!("   {} marked", view.marks.len()),
            t.primary,
        ));
    }
    draw_title(frame, area, t, news);

    // Small terminals get the results alone; the source is in their title.
    let mut right = body;
    if body.width >= 78 && body.height >= 14 {
        let width = ((u32::from(body.width) * 27 / 100) as u16).clamp(28, 44);
        let [left, rest] =
            Layout::horizontal([Constraint::Length(width), Constraint::Min(1)]).areas(body);
        right = rest;
        let rows = view.sources().len() as u16 + 4;
        let [top, bottom] =
            Layout::vertical([Constraint::Length(rows), Constraint::Min(1)]).areas(left);
        let link = draw_sources(frame, top, t, view);
        draw_details(frame, bottom, t, view);
        draw_right(frame, right, app, view);
        link_panes(frame, t, left, right, link);
    } else {
        draw_right(frame, right, app, view);
    }

    let g = t.glyphs;
    let (updown, sides) = (
        format!("{}{}", g.up, g.down),
        format!("{}{}", g.left, g.right),
    );
    let install = match view.marks.len() {
        0 => "install".to_string(),
        n => format!("install {n}"),
    };
    let shown = app.armed.as_ref().filter(|plan| {
        // The same call the pane makes: is every command on it?
        command_lines(focus_pane(t, "", true).inner(right), app, plan).1
    });
    let keys = if app.armed.is_some() {
        match shown {
            Some(_) => vec![("i", "run"), ("esc", "back")],
            None => vec![("esc", "back")],
        }
    } else if view.typing {
        vec![("enter", "search"), ("esc", "back")]
    } else {
        vec![
            ("/", "search"),
            (updown.as_str(), "move"),
            (sides.as_str(), "source"),
            ("space", "mark"),
            ("i", install.as_str()),
            ("esc", "back"),
        ]
    };
    let keys = match app.flash() {
        Some(flash) => Line::styled(g.prose(flash.to_string()), t.accent),
        None if view.check.is_some() => {
            let mut line = keys_line(t, &[("esc", "back")]);
            line.push_span(Span::styled(
                format!("  {} checking for updates", app.spinner()),
                t.accent,
            ));
            line
        }
        None => keys_line(t, &keys),
    };
    frame.render_widget(keys, bottom_line(footer));
    shown.cloned()
}

fn draw_sources(frame: &mut Frame, area: Rect, t: &Theme, view: &SearchView) -> Option<u16> {
    let pane = focus_pane(t, " Sources ", false)
        .border_style(t.focus)
        .padding(Padding::ZERO);
    let inner = pane.inner(area);
    frame.render_widget(pane, area);
    let asked = !view.asked.is_empty() && view.job.is_none();
    let row = |i: usize, name: &str, id: Option<&SourceId>| {
        let failed = id.is_some_and(|id| view.found.failed.iter().any(|(f, _)| f == id));
        let count = match (asked, failed) {
            (false, _) => Line::raw(""),
            (_, true) => Line::styled("failed", t.error),
            _ => Line::raw(view.count(id)),
        };
        let style = if i == view.source {
            t.selected
        } else {
            t.primary
        };
        Row::new([
            Cell::from(name.to_string()),
            Cell::from(count.alignment(Alignment::Right)),
        ])
        .style(style)
    };
    let mut rows = vec![row(0, "all", None)];
    for (i, id) in view.sources().into_iter().enumerate() {
        rows.push(row(i + 1, id.as_str(), Some(id)));
    }
    let header = [
        Line::raw("Source"),
        Line::raw("Found").alignment(Alignment::Right),
    ];
    let table = Table::new(rows, [Constraint::Length(9), Constraint::Length(6)])
        .header(Row::new(header).style(t.dim))
        .highlight_symbol(t.glyphs.pointer);
    let mut state = TableState::default().with_selected(view.source);
    frame.render_stateful_widget(table, inner, &mut state);
    let y = inner.y + 1 + view.source.checked_sub(state.offset())? as u16;
    (y < inner.bottom()).then_some(y)
}

fn draw_details(frame: &mut Frame, area: Rect, t: &Theme, view: &SearchView) {
    let Some(hit) = view.current().filter(|_| view.job.is_none()) else {
        frame.render_widget(focus_pane(t, " Package ", false), area);
        return;
    };
    let pane = focus_pane(t, format!(" {} ", hit.name), false);
    let inner = pane.inner(area);
    frame.render_widget(pane, area);
    let mut lines = Vec::new();
    if let Some(title) = &hit.title {
        lines.push(Line::styled(title.clone(), t.title));
    }
    if !hit.description.is_empty() {
        lines.push(Line::styled(hit.description.clone(), t.primary));
    }
    lines = wrap_lines(lines, inner.width);
    if !lines.is_empty() {
        lines.push(Line::default());
    }
    for (label, value) in details(hit, view.facts.get(&hit.id())) {
        let style = if value == NOBODY || label == "Outdated" {
            t.accent
        } else {
            t.primary
        };
        let (label, value) = (format!("{label:<12}"), Span::styled(value, style));
        if label.len() + value.width() <= inner.width.into() {
            lines.push(Line::from(vec![Span::styled(label, t.dim), value]));
        } else {
            // Whole, under its label: the end may be what tells two apart.
            lines.push(Line::styled(label, t.dim));
            lines.extend(wrap_lines(vec![value.into()], inner.width));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

const NOBODY: &str = "nobody";

/// What is worth knowing before an install, label and value.
fn details(hit: &Hit, facts: Option<&Vec<(String, String)>>) -> Vec<(&'static str, String)> {
    let day = |unix: i64| {
        chrono::DateTime::from_timestamp(unix, 0)
            .map_or_else(String::new, |d| d.format("%-d %b %Y").to_string())
    };
    let mut out = vec![("Version", hit.version.clone())];
    match hit.scope {
        Some(scope) => out.push(("Remote", format!("{}, {}", hit.repo, scope.label()))),
        None if hit.source == SourceId::pacman() => out.push(("Repo", hit.repo.clone())),
        None => {}
    }
    if hit.installed {
        out.push(("Here", "installed".into()));
    }
    for (label, value) in facts.into_iter().flatten() {
        // The labels are ours, only looked up by name.
        let label = ["Download", "Installed", "Built", "Page"]
            .into_iter()
            .find(|l| l == label);
        out.extend(label.map(|l| (l, value.clone())));
    }
    if let Some(aur) = &hit.aur {
        let who = aur.maintainer.clone().unwrap_or_else(|| NOBODY.into());
        out.push(("Maintainer", who));
        out.push(("Votes", aur.votes.to_string()));
        out.push(("Changed", day(aur.last_modified)));
        out.push(("Uploaded", day(aur.first_submitted)));
        out.extend(aur.out_of_date.map(|then| ("Outdated", day(then))));
    }
    out
}

fn draw_right(frame: &mut Frame, area: Rect, app: &App, view: &SearchView) {
    let t = &app.theme;
    if let Some(plan) = &app.armed {
        let n = view.picks().len();
        let what = format!(" Install {n} package{} ", if n == 1 { "" } else { "s" });
        let pane = focus_pane(t, what, true);
        let inner = pane.inner(area);
        frame.render_widget(pane, area);
        let (mut lines, whole) = command_lines(inner, app, plan);
        if whole {
            lines.push(Line::default());
            let notes = notes(view, plan).into_iter();
            let notes =
                notes.map(|(text, warn)| Line::styled(text, if warn { t.accent } else { t.dim }));
            lines.extend(wrap_lines(notes.collect(), inner.width));
        }
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }

    let shown = view.shown();
    let searching = view.job.is_some();
    let small = area.width == frame.area().width;
    let title = match view.selected_source().filter(|_| small) {
        Some(id) => format!(" Results: {id} "),
        None => " Results ".into(),
    };
    let mut pane = focus_pane(t, title, true);
    let inner = pane.inner(area);
    let [field, _, list] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(inner);
    let room = usize::from(list.height.saturating_sub(1)).max(1);
    // The cursor stays in the middle until the list ends.
    let top = view
        .cursor
        .saturating_sub(room / 2)
        .min(shown.len().saturating_sub(room));
    if !shown.is_empty() && !searching {
        let range = format!(
            " {}-{} of {} ",
            top + 1,
            (top + room).min(shown.len()),
            view.count(view.selected_source()),
        );
        pane = pane.title_top(Line::styled(range, t.dim).alignment(Alignment::Right));
    }
    frame.render_widget(pane, area);

    let (words, cursor) = match view.typing {
        true => (&view.query, t.glyphs.cursor),
        false => (&view.asked, ""),
    };
    let mut line = Line::from(vec![
        Span::styled("/ ", t.accent),
        Span::styled(format!("{words}{cursor}"), t.primary),
    ]);
    if searching {
        line.push_span(Span::styled(
            format!("   {} searching", app.spinner()),
            t.accent,
        ));
    }
    frame.render_widget(line, field);
    if searching {
        return;
    }
    let say = view.error.as_deref().or(view.failure());
    if let Some(why) = say {
        let lines = wrap_lines(vec![Line::styled(why.to_string(), t.error)], list.width);
        frame.render_widget(Paragraph::new(lines), list);
        return;
    }
    if shown.is_empty() {
        if !view.asked.is_empty() {
            let mut lines = vec![Line::styled("Nothing found", t.dim)];
            let failed = view.found.failed.iter();
            lines.extend(failed.map(|(id, _)| Line::styled(format!("{id} not searched"), t.error)));
            frame.render_widget(Paragraph::new(lines), list);
        }
        return;
    }
    draw_results(frame, list, t, view, &shown, top);
}

fn draw_results(
    frame: &mut Frame,
    area: Rect,
    t: &Theme,
    view: &SearchView,
    shown: &[&Hit],
    top: usize,
) {
    use unicode_width::UnicodeWidthStr;
    let page: Vec<&Hit> = shown
        .iter()
        .skip(top)
        .take(area.height.into())
        .copied()
        .collect();
    let source = |h: &Hit| from(h, &view.found.hits);
    let widest = |text: &dyn Fn(&Hit) -> String, most: u16| {
        let widths = page.iter().map(|h| text(h).width() as u16);
        widths.max().unwrap_or(0).clamp(7, most.max(7))
    };
    let name_w = widest(&|h| h.name.clone(), area.width * 2 / 5);
    let version_w = widest(&|h| h.version.clone(), 14);
    let source_w = widest(&source, 24);
    let rows = page.iter().enumerate().map(|(i, h)| {
        let marked = view.marks.iter().any(|m| m.id() == h.id());
        let mark = match (h.installed, marked) {
            (true, _) => String::new(),
            (_, true) => format!("[{}]", t.glyphs.check),
            _ => "[ ]".into(),
        };
        let mut about = Line::default();
        let mut note = |text: &'static str, style| {
            about.push_span(Span::styled(text, style));
            about.push_span(Span::raw("  "));
        };
        if h.installed {
            note("installed", t.success);
        }
        if let Some(aur) = &h.aur {
            if aur.maintainer.is_none() {
                note("no maintainer", t.accent);
            }
            if aur.out_of_date.is_some() {
                note("out of date", t.accent);
            }
        }
        about.push_span(Span::styled(h.description.clone(), t.dim));
        let row = Row::new([
            Cell::from(mark),
            Cell::from(cut(&h.name, name_w, t)),
            Cell::from(cut(&h.version, version_w, t)),
            Cell::from(source(h)),
            Cell::from(about),
        ]);
        row.style(if top + i == view.cursor {
            t.selected
        } else {
            t.primary
        })
    });
    // Descriptions of a word or less say nothing: the names take that room.
    let taken = 3 + version_w + source_w + 4;
    let about = area.width.saturating_sub(taken + name_w) >= 14;
    let widths = [
        Constraint::Length(3),
        if about {
            Constraint::Length(name_w)
        } else {
            Constraint::Min(name_w)
        },
        Constraint::Length(version_w),
        Constraint::Length(source_w),
        if about {
            Constraint::Min(0)
        } else {
            Constraint::Length(0)
        },
    ];
    let title = if about { "About" } else { "" };
    let header = Row::new(["", "Package", "Version", "Source", title]).style(t.dim);
    let table = Table::new(rows, widths).header(header).column_spacing(1);
    frame.render_widget(table, area);
}

fn cut(text: &str, room: u16, t: &Theme) -> String {
    crate::cli::install::cut(text, room.into(), t.glyphs.ellipsis)
}

/// What to know about the commands above, and whether it is a warning.
fn notes(view: &SearchView, plan: &ActionPlan) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    if view.pending > 0 {
        let s = if view.pending == 1 { "" } else { "s" };
        out.push((
            format!(
                "{} update{s} pending: the system is updated too",
                view.pending
            ),
            true,
        ));
    }
    let silent: Vec<&str> = plan
        .steps
        .iter()
        .filter(|s| !s.interactive)
        .map(|s| s.source_id.as_str())
        .collect();
    if !silent.is_empty() {
        out.push((
            format!("starts without asking: {}", silent.join(", ")),
            true,
        ));
    }
    let now = chrono::Utc::now().timestamp();
    for hit in view.picks() {
        let line = behind(&hit, now).unwrap_or_else(|| {
            let mut line = format!("{}/{}: {}", hit.source, hit.name, hit.version);
            for (label, value) in view.facts.get(&hit.id()).into_iter().flatten() {
                match label.as_str() {
                    "Download" => line.push_str(&format!(", {value} download")),
                    "Installed" => line.push_str(&format!(", {value} installed")),
                    _ => {}
                }
            }
            line
        });
        out.push((line, false));
    }
    out
}

/// The steps of a running install, one row a source.
pub fn draw_steps(frame: &mut Frame, area: Rect, t: &Theme, d: &Dashboard) -> Option<u16> {
    let on = d
        .foreground
        .and_then(|i| d.lanes.get(i))
        .map(|l| &l.source_id);
    let mut ids: Vec<&SourceId> = Vec::new();
    for lane in &d.lanes {
        if !ids.contains(&&lane.source_id) {
            ids.push(&lane.source_id);
        }
    }
    let rows: Vec<Row> = ids
        .iter()
        .map(|id| {
            let (_, word, style) = super::draw::step_word(t, d, id.as_str());
            let row = Row::new([
                Cell::from(id.as_str().to_string()),
                Cell::from(Line::styled(word, style)),
            ]);
            row.style(if on == Some(*id) {
                t.selected
            } else {
                t.primary
            })
        })
        .collect();
    let current = on.and_then(|on| ids.iter().position(|id| *id == on));
    let table = Table::new(rows, [Constraint::Length(12), Constraint::Min(8)])
        .header(Row::new(["Source", "Step"]).style(t.dim))
        .highlight_spacing(ratatui::widgets::HighlightSpacing::Always)
        .highlight_symbol(t.glyphs.pointer);
    let mut state = TableState::default().with_selected(current);
    frame.render_stateful_widget(table, area, &mut state);
    let y = area.y + 1 + current?.checked_sub(state.offset())? as u16;
    (y < area.bottom()).then_some(y)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::app::{AppOptions, ExecKind, InputMode};
    use super::super::draw;
    use super::*;
    use crate::executor::StepReport;
    use crate::model::{FlatpakScope, Source, SourceKind};
    use crate::providers::search::AurFacts;
    use crate::providers::test_support::MockRunner;
    use ratatui::{Terminal, backend::TestBackend};

    fn hit(source: SourceId, name: &str) -> Hit {
        Hit {
            source,
            name: name.into(),
            title: None,
            version: "1.0-1".into(),
            description: format!("what {name} does"),
            repo: "extra".into(),
            scope: None,
            installed: false,
            aur: None,
        }
    }

    fn scan() -> ScanResult {
        let mut scan = ScanResult::empty();
        for (id, kind) in [
            (SourceId::pacman(), SourceKind::Pacman),
            (SourceId::aur(), SourceKind::Aur),
            (SourceId::cargo(), SourceKind::Cargo),
        ] {
            scan.sources.push(Source {
                id,
                kind,
                available: true,
                last_scanned: None,
                accurate_updates: true,
                scan_error: None,
            });
        }
        scan
    }

    fn answer(view: &mut SearchView, found: Result<Found, String>) {
        let (tx, rx) = mpsc::channel();
        let facts = HashMap::new();
        let scan = view.scan.clone();
        tx.send(Answer { scan, found, facts }).ok();
        view.asked = "helix".into();
        view.typing = false;
        view.job = Some(rx);
        view.land();
    }

    fn found(hits: Vec<Hit>) -> Result<Found, String> {
        Ok(Found {
            hits,
            failed: vec![(SourceId::cargo(), "crates.io did not answer".into())],
        })
    }

    fn three() -> Vec<Hit> {
        let mut here = hit(SourceId::pacman(), "helix-here");
        here.installed = true;
        let mut old = hit(SourceId::aur(), "helix-git");
        old.aur = Some(AurFacts {
            votes: 3,
            popularity: 0.0,
            maintainer: None,
            out_of_date: Some(1),
            first_submitted: 0,
            last_modified: 0,
        });
        vec![hit(SourceId::pacman(), "helix"), old, here]
    }

    fn app(hits: Vec<Hit>) -> App {
        let mut app = App::new(scan(), Theme::none(), AppOptions::test());
        app.open_search(scan);
        answer(app.search.as_mut().unwrap(), found(hits));
        app
    }

    fn render(app: &App, width: u16, height: u16) -> (String, Option<ActionPlan>) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut shown = None;
        terminal.draw(|f| shown = draw::draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let rows = buffer.content.chunks(width.into());
        let line = |r: &[ratatui::buffer::Cell]| r.iter().map(|c| c.symbol()).collect::<String>();
        let text = rows.map(|r| line(r).trim_end().to_string());
        (text.collect::<Vec<_>>().join("\n"), shown)
    }

    fn type_in(view: &mut SearchView, words: &str) {
        for c in words.chars() {
            assert!(!view.edit(Action::FilterChar(c), MockRunner::new));
        }
    }

    #[test]
    fn enter_asks_once_there_are_words_and_escape_leaves_an_empty_screen() {
        let mut view = SearchView::new(ScanResult::empty());
        type_in(&mut view, " ");
        assert!(!view.edit(Action::FilterAccept, MockRunner::new));
        assert!(view.typing && view.job.is_none(), "nothing to search for");
        type_in(&mut view, "hel");
        view.edit(Action::FilterBackspace, MockRunner::new);
        view.edit(Action::FilterAccept, MockRunner::new);
        assert_eq!(view.asked, "he");
        assert!(!view.typing && view.job.is_some());
        assert!(SearchView::new(scan()).edit(Action::FilterCancel, MockRunner::new));
    }

    #[test]
    fn escape_in_a_new_search_goes_back_to_the_results() {
        let mut app = app(three());
        app.open_search(scan);
        assert_eq!(app.input_mode(), InputMode::SearchField);
        let view = app.search.as_mut().unwrap();
        assert!(!view.edit(Action::FilterCancel, MockRunner::new));
        assert_eq!(view.shown().len(), 3, "the results were kept");
        assert_eq!(app.input_mode(), InputMode::Search);
    }

    #[test]
    fn marks_span_sources_and_what_is_installed_takes_none() {
        let mut app = app(three());
        let view = app.search.as_mut().unwrap();
        assert_eq!(view.picks()[0].name, "helix", "no mark: the row it is on");
        assert_eq!(view.mark(), None);
        view.move_by(1);
        assert_eq!(view.mark(), None);
        view.move_by(9);
        assert!(view.mark().unwrap().contains("already installed"));
        // Another source on screen drops nothing.
        view.next_source(1);
        assert_eq!(view.shown().len(), 2);
        let names: Vec<_> = view.picks().into_iter().map(|h| h.name).collect();
        assert_eq!(names, ["helix", "helix-git"]);
        view.mark();
        assert_eq!(view.picks().len(), 1, "the second press takes it back");
    }

    #[test]
    fn nothing_is_marked_while_the_rows_are_hidden() {
        let mut app = app(three());
        let view = app.search.as_mut().unwrap();
        let (_tx, rx) = mpsc::channel();
        view.job = Some(rx);
        assert_eq!(view.mark(), None);
        assert!(view.marks.is_empty());
    }

    #[test]
    fn a_marked_package_installed_elsewhere_loses_its_mark() {
        let mut app = app(three());
        let view = app.search.as_mut().unwrap();
        view.mark();
        view.move_by(1);
        view.mark();
        let mut hits = three();
        hits[0].installed = true;
        answer(view, found(hits));
        let names: Vec<_> = view.picks().into_iter().map(|h| h.name).collect();
        assert_eq!(names, ["helix-git"]);
    }

    fn wait(view: &mut SearchView) -> (anyhow::Result<Prepared>, bool) {
        for _ in 0..500 {
            if let Some(made) = view.checked() {
                return made;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("never made");
    }

    #[test]
    fn the_commands_are_made_beside_the_screen_and_run_only_when_seen() {
        let mut app = app(three());
        let update = app.opts.update.clone();
        let view = app.search.as_mut().unwrap();
        let pacman = || MockRunner::new().with("pacman -Qu", "", 1);
        for run in [false, true] {
            assert!(view.prepare(pacman, update.clone(), None, run));
            let (made, seen) = wait(view);
            assert_eq!((made.unwrap().plan.steps.len(), seen), (1, run));
            assert!(view.check.is_none());
        }
        view.move_by(2);
        assert!(!view.prepare(pacman, update, None, false), "installed");
    }

    #[test]
    fn a_source_that_moved_loses_its_marks_and_makes_no_commands() {
        let mut app = app(vec![
            hit(SourceId::npm(), "@a/x"),
            hit(SourceId::pacman(), "b"),
        ]);
        let update = app.opts.update.clone();
        let view = app.search.as_mut().unwrap();
        view.mark();
        view.move_by(1);
        view.mark();
        // npm does not answer: nobody knows where it would come from.
        assert!(view.prepare(MockRunner::new, update, None, true));
        let why = wait(view).0.err().unwrap().to_string();
        assert!(why.contains("npm may install from somewhere else"), "{why}");
        assert_eq!(view.marks.len(), 1);
        assert_eq!(view.marks[0].name, "b");
    }

    /// Lanes are sessions of their own: the password is not found there.
    #[test]
    fn what_needs_no_sudo_never_shares_the_terminal_of_an_install() {
        let mut picks = three();
        picks.truncate(1);
        picks.extend(["uv", "pipx", "cargo"].map(|id| hit(SourceId(id.into()), "x")));
        let context = crate::planner::InstallContext {
            helper: None,
            npm_prefix: None,
            upgrade: false,
        };
        let plan = crate::planner::plan_install(&picks, &context).unwrap();
        let lanes = crate::executor::background_lanes(&plan, Some("sudo"));
        for (i, step) in plan.steps.iter().enumerate() {
            let alone = lanes.iter().flatten().any(|l| *l == i);
            assert_eq!(alone, !crate::executor::sudo::needed_by(step), "{step:?}");
        }
    }

    #[test]
    fn an_installed_row_without_marks_installs_nothing() {
        let mut app = app(three());
        let view = app.search.as_mut().unwrap();
        view.move_by(2);
        assert!(view.picks().is_empty());
    }

    #[test]
    fn only_what_did_not_install_stays_marked() {
        let mut app = app(three());
        let view = app.search.as_mut().unwrap();
        view.mark();
        view.move_by(1);
        view.mark();
        let step = |source_id, status| StepReport {
            source_id,
            label: "install".into(),
            targets: 1,
            status,
        };
        let failed = StepStatus::Skipped {
            reason: "no".into(),
        };
        let report = ExecutionReport {
            steps: vec![
                step(SourceId::pacman(), StepStatus::Succeeded),
                step(SourceId::aur(), failed),
            ],
            log_path: Default::default(),
        };
        view.installed(&report, MockRunner::new);
        assert_eq!(view.marks.len(), 1);
        assert_eq!(view.marks[0].name, "helix-git");
        assert!(view.picks().is_empty(), "not while it looks again");
    }

    #[test]
    fn no_results_put_you_back_in_the_field_and_errors_are_said() {
        let mut app = app(vec![]);
        assert!(app.search.as_ref().unwrap().typing);
        let (text, _) = render(&app, 100, 30);
        assert!(text.contains("Nothing found"), "{text}");
        assert!(text.contains("cargo not searched"), "{text}");
        answer(app.search.as_mut().unwrap(), Err("offline".into()));
        assert!(render(&app, 100, 30).0.contains("offline"));
    }

    #[test]
    fn every_size_draws_and_says_who_is_behind_a_package() {
        let mut app = app(three());
        for (width, height) in [(10, 4), (30, 8), (60, 15), (80, 24), (130, 44)] {
            let (text, _) = render(&app, width, height);
            assert!(text.is_ascii(), "{text}");
        }
        app.search_move(1);
        let (text, _) = render(&app, 110, 30);
        for want in [
            "helix-here",
            "installed",
            "no maintainer  out of date",
            "Maintainer  nobody",
            "cargo",
            "failed",
            "1-3 of 3+",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
    }

    #[test]
    fn a_long_remote_is_whole_beside_the_results() {
        let hits = ["east", "west"].map(|end| Hit {
            scope: Some(FlatpakScope::User),
            repo: format!("shared-prefix-remote-{end}"),
            ..hit(SourceId::flatpak(), "a.b.C")
        });
        let mut app = app(hits.into());
        app.search_move(1);
        let (text, _) = render(&app, 120, 30);
        assert!(text.contains("shared-prefix-remote-west"), "{text}");
    }

    #[test]
    fn only_commands_all_on_screen_can_run() {
        let mut app = app(three());
        let view = app.search.as_mut().unwrap();
        view.mark();
        let runner = MockRunner::new().with("pacman -Qu", "", 1);
        let picks = view.picks();
        let update = app.opts.update.clone();
        let tool = Some("sudo");
        let made =
            crate::cli::install::prepare(&runner, &scan(), &picks, false, &update, tool).unwrap();
        assert!(!made.upgrade);
        app.review_key = "i";
        app.armed = Some(made.plan.clone());
        let (text, shown) = render(&app, 100, 30);
        assert!(text.contains("pacman -S"), "{text}");
        assert!(text.contains("i again runs these"), "{text}");
        assert_eq!(shown, Some(made.plan));
        let (text, shown) = render(&app, 40, 6);
        assert_eq!(shown, None, "{text}");
    }

    #[test]
    fn a_running_install_has_a_row_for_each_source() {
        let mut app = app(three());
        let view = app.search.as_mut().unwrap();
        view.mark();
        let runner = MockRunner::new().with("pacman -Qu", "", 1);
        let picks = view.picks();
        let update = app.opts.update.clone();
        let made =
            crate::cli::install::prepare(&runner, &scan(), &picks, false, &update, Some("sudo"))
                .unwrap();
        app.start_update(20, 70, &made.plan, ExecKind::Install);
        let (text, _) = render(&app, 110, 30);
        assert!(text.contains("Installing"), "{text}");
        assert!(text.contains("Step") && text.contains("waiting"), "{text}");
        assert!(!text.contains("cargo"), "only what is installed: {text}");
    }
}
