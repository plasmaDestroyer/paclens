//! Immediate-mode rendering. Every function here takes `&App` and never mutates
//! it: each frame rebuilds the whole UI from current state.
//!
//! `draw` dispatches on the active screen after the overlays (exec console,
//! log viewer). The dashboard pairs the sources with the selected plan or
//! live activity. Below a minimum size the panel is replaced by a terse
//! notice so the frame never renders broken.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Padding, Paragraph, Row, Table, TableState};

use crate::format::{human_bytes, relative_time};
use crate::tui::app::{App, DashPane, MatchField as PkgMatchField, PkgRow, RestartView, Screen};
use crate::tui::theme::Theme;

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 10;
/// Below this the package screen stacks the detail pane under the table
/// instead of beside it (design: the pane is always open).
const SIDE_PANE_MIN_WIDTH: u16 = 90;
/// The pane never grows past this: its text is one description and one why
/// report, and the width beyond that reads better as table.
const PANE_MAX_WIDTH: u16 = 64;

/// Below this nothing but a notice is drawn.
pub fn too_small(area: Rect) -> bool {
    area.width < MIN_WIDTH || area.height < MIN_HEIGHT
}

/// Returns the plan whose commands are all on screen: what `u` may run.
pub fn draw(frame: &mut Frame, app: &App) -> Option<crate::model::ActionPlan> {
    let area = frame.area();
    frame.buffer_mut().set_style(area, app.theme.primary);
    if too_small(area) {
        render_too_small(frame, area, app);
        return None;
    }
    let displayed = draw_screen(frame, area, app);
    // The terminal view has no title line of its own to carry the count.
    if let Some(view) = app.exec()
        && view.done.is_none()
        && view.waiting.is_none()
        && let Some((exited, total)) = view.progress
        && !app.exec_hidden()
        && view
            .dashboard
            .as_ref()
            .is_none_or(|d| d.focus == super::dashboard::Focus::Terminal)
    {
        let text = format!(" {exited}/{total} steps ");
        let width = text.len() as u16;
        let right = area.right() - 2 - if app.auto() { 14 } else { 0 };
        if right >= area.x + 26 + width {
            frame.render_widget(
                Span::styled(text, app.theme.focus),
                Rect::new(right - width, area.y, width, 1),
            );
        }
    }
    if app.auto() {
        // On every screen while it is on, not only when it was turned on.
        let mark = " full auto on ";
        let w = mark.len() as u16;
        let rect = Rect::new(area.right() - w - 2, area.y, w, 1);
        frame.render_widget(Span::styled(mark, app.theme.accent), rect);
    }
    if let Some(picker) = &app.picker {
        draw_picker(frame, area, &app.theme, picker);
        return None;
    }
    displayed
}

fn draw_picker(frame: &mut Frame, area: Rect, t: &Theme, picker: &super::theme::Picker) {
    use crate::config::ColorTheme;
    let names = ColorTheme::CHOICES;
    let note = if picker.failed {
        Some("Save failed. Esc cancels")
    } else if !picker.rgb {
        Some("No 24-bit: using terminal")
    } else {
        None
    };
    let height = if picker.disabled.is_some() {
        5
    } else {
        names.len() as u16 + 4 + u16::from(note.is_some())
    };
    let mut rect = centered(area, 29, height);
    rect.x = area.right() - rect.width;
    let block = panel(t, " Theme ");
    let inner = block.inner(rect);
    frame.render_widget(ratatui::widgets::Clear, rect);
    frame.buffer_mut().set_style(rect, t.primary);
    frame.render_widget(block, rect);
    let mut lines = Vec::new();
    if let Some(why) = picker.disabled {
        lines.push(Line::styled("Colour disabled", t.title));
        lines.push(Line::styled(why, t.primary));
        lines.push(Line::styled("Esc close", t.key));
    } else {
        let room = usize::from(inner.height) - 2 - usize::from(note.is_some());
        let top = (picker.index + 1).saturating_sub(room);
        for (i, &name) in names.iter().enumerate().skip(top).take(room) {
            let selected = picker.index == i;
            let marker = if selected { t.glyphs.pointer } else { "  " };
            lines.push(Line::styled(
                format!("{marker}{name:<22}"),
                if selected { t.selected } else { t.primary },
            ));
        }
        if let Some(text) = note {
            lines.push(Line::styled(text, t.accent));
        }
        lines.push(Line::styled("Up/down preview", t.dim));
        lines.push(Line::styled("Enter save   Esc cancel", t.key));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_screen(frame: &mut Frame, area: Rect, app: &App) -> Option<crate::model::ActionPlan> {
    // No cold-start splash: the scan reports its detected sources before it
    // counts anything, so the first frame is a dashboard with rows in it
    // (design §13, 2026-09-09).
    // Overlays cover whatever screen is active (the dashboard owns the
    // update flow — the console and log viewer draw on top of it).
    if let Some(view) = &app.prompt {
        draw_prompt(frame, area, app, view);
        return None;
    }
    if let Some(view) = app.exec().filter(|_| !app.exec_hidden()) {
        if let Some(d) = &view.dashboard
            && d.focus != super::dashboard::Focus::Terminal
        {
            draw_update(frame, area, app, view, d);
        } else {
            draw_exec(frame, area, app, view);
        }
        return None;
    }
    if let Some(view) = app.log_view() {
        draw_log(frame, area, app, view);
        return None;
    }
    if let Some(view) = &app.restart {
        draw_restart(frame, area, app, view);
        return None;
    }
    if !matches!(app.screen(), Screen::Dashboard | Screen::Search)
        && !app.is_help_open()
        && !app.auto_open()
        && let Some(plan) = app.armed.as_ref()
    {
        return draw_review(frame, area, app, plan);
    }
    let mut displayed = None;
    match app.screen() {
        Screen::Dashboard => displayed = draw_dashboard(frame, area, app),
        Screen::Packages => draw_packages(frame, area, app),
        Screen::Overlaps => draw_overlaps(frame, area, app),
        Screen::Storage => draw_storage(frame, area, app),
        Screen::Cleanup => draw_cleanup(frame, area, app),
        Screen::History => draw_history(frame, area, app),
        Screen::Search => {
            if let Some(view) = &app.search {
                displayed = super::search::draw(frame, area, app, view);
            }
        }
    }
    if app.is_help_open() {
        draw_help(frame, area, app);
        return None;
    }
    if app.auto_ask() {
        draw_auto_warning(frame, area, app);
        return None;
    }
    if app.auto_open() {
        draw_auto_settings(frame, area, app);
        return None;
    }
    displayed
}

/// Every key, by screen — what the one-line footers have no room for.
const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "everywhere",
        &[
            ("j/k wheel", "move or scroll"),
            ("enter", "look closer"),
            ("esc", "back"),
            ("L", "update log"),
            ("T", "preview and save theme"),
            ("?", "this list"),
            ("q", "quit"),
        ],
    ),
    (
        "dashboard",
        &[
            ("u", "commands, again to run"),
            ("/", "search and install"),
            ("F4 / esc", "terminal / back or hide"),
            ("space", "toggle a source"),
            ("arrows", "move / switch panes"),
            ("a", "auto settings"),
            ("p", "failed run as AI prompt"),
            ("r", "refresh"),
            ("o", "overlaps"),
            ("c", "cleanup"),
            ("s", "storage"),
            ("S", "restart services"),
            ("H", "history"),
        ],
    ),
    (
        "packages",
        &[
            ("enter", "expand why, R twice removes"),
            ("space", "hold AUR package (paru)"),
            ("b", "rebuild AUR package"),
            ("/ s", "filter, sort"),
            ("[ ]", "move the divider"),
            ("pgup/pgdn", "page"),
        ],
    ),
    (
        "overlaps",
        &[
            ("d", "flip direction"),
            ("x", "review copy, x again runs"),
            ("R", "remove verified source x2"),
        ],
    ),
    (
        "search",
        &[
            ("space", "mark a package"),
            ("i", "commands, again installs"),
        ],
    ),
    (
        "storage, cleanup",
        &[
            ("enter", "show or hide details"),
            ("R", "twice to remove (why open)"),
            ("p / a", "clean pacman / AUR cache"),
            ("n", "next finding"),
        ],
    ),
    ("history", &[("h/l", "switch pane")]),
];

fn draw_help(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let groups = if area.width >= 76 {
        vec![&HELP[..2], &HELP[2..]]
    } else {
        vec![HELP]
    };
    let columns: Vec<_> = groups
        .into_iter()
        .map(|group| {
            let mut lines = Vec::new();
            for (screen, keys) in group {
                if area.height >= 27 && !lines.is_empty() {
                    lines.push(Line::default());
                }
                lines.push(Line::styled(*screen, theme.header));
                for (key, what) in *keys {
                    lines.push(Line::from(vec![
                        Span::styled(*key, theme.key),
                        Span::raw(" ".repeat(10usize.saturating_sub(key.len()))),
                        Span::styled(*what, theme.primary),
                    ]));
                }
            }
            lines
        })
        .collect();
    let height = columns.iter().map(Vec::len).max().unwrap_or_default() as u16 + 2;
    let rect = centered(
        area,
        (39 * columns.len() as u16 + 2).min(area.width),
        height.min(area.height),
    );
    let block = panel(theme, " keys · esc closes ");
    let inner = block.inner(rect);
    frame.render_widget(ratatui::widgets::Clear, area);
    frame.buffer_mut().set_style(area, app.theme.primary);
    frame.render_widget(block, rect);
    let slots = Layout::horizontal(vec![Constraint::Fill(1); columns.len()]).split(inner);
    for (lines, slot) in columns.into_iter().zip(slots.iter()) {
        frame.render_widget(Paragraph::new(lines), *slot);
    }
}

/// What an update does by itself, one letter each (`a`).
fn draw_auto_settings(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let update = &app.opts.update;
    let on = |yes: bool| if yes { "on" } else { "off" };
    let restarts = update.restart_services();
    let sudo = if app.auto() {
        "on"
    } else {
        on(update.sudo_loop)
    };
    let rows = [
        ("a", "full auto", on(app.auto()), "answers \"Proceed?\""),
        ("p", "parallel", on(update.parallel), "others beside pacman"),
        (
            "r",
            "restart services",
            restarts.name(),
            "auto: small helpers",
        ),
        ("s", "one password", sudo, "sudo stays unlocked"),
        (
            "n",
            "reboot notice",
            on(update.notify_reboot),
            "on the desktop",
        ),
        (
            "c",
            "cleanup",
            on(app.opts.after_update),
            "opens after an update",
        ),
    ];
    let mut lines: Vec<Line> = rows
        .into_iter()
        .map(|(key, name, value, what)| {
            let style = match value {
                "off" | "never" => theme.dim,
                "ask" => theme.primary,
                _ => theme.success,
            };
            Line::from(vec![
                Span::styled(key, theme.key),
                Span::styled(format!("  {name:<18}"), theme.primary),
                Span::styled(format!("{value:<7}"), style),
                Span::styled(what, theme.dim),
            ])
        })
        .collect();
    lines.push(match app.flash() {
        Some(text) => Line::styled(theme.glyphs.prose(text.to_string()), theme.accent),
        None if app.exec_hidden() => {
            Line::styled("The running update keeps its commands.", theme.dim)
        }
        None => Line::default(),
    });
    lines.push(keys_line(theme, &[("w", "save"), ("esc", "close")]));
    let block = panel(theme, " auto ");
    let rect = centered(area, 54.min(area.width), 10.min(area.height));
    let inner = block.inner(rect);
    frame.render_widget(ratatui::widgets::Clear, area);
    frame.buffer_mut().set_style(area, app.theme.primary);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Can the whole warning be read here? Its `y` counts only then.
pub fn auto_warning_fits(area: Rect) -> bool {
    area.width >= 70 && area.height >= 18
}

/// What full auto gives up, shown every time it is turned on (#27, design §4).
fn draw_auto_warning(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let mut text: Vec<Line> = crate::executor::full_auto::warning(
        app.scan().aur_helper.helper() == Some(crate::providers::aur::AurHelper::Paru),
        app.privilege_tool() == Some("sudo"),
    )
    .into_iter()
    .map(Line::from)
    .collect();
    text.extend([
        Line::default(),
        Line::styled(
            "On until you quit paclens. w in the auto settings keeps it on.",
            theme.dim,
        ),
        Line::default(),
        keys_line(
            theme,
            &[("y", "turn on"), ("any other key", "leave it off")],
        ),
    ]);
    if !auto_warning_fits(area) {
        text = vec![
            Line::from("Make the terminal at least 70x18 to read what full auto does."),
            Line::default(),
            keys_line(theme, &[("any key", "back")]),
        ];
    }
    let rect = centered(area, 70.min(area.width), 18.min(area.height));
    let block = panel(theme, " turn on full auto? ");
    let inner = block.inner(rect);
    frame.render_widget(ratatui::widgets::Clear, area);
    frame.buffer_mut().set_style(area, app.theme.primary);
    frame.render_widget(block, rect);
    frame.render_widget(
        Paragraph::new(text).wrap(ratatui::widgets::Wrap { trim: false }),
        inner,
    );
}

/// The pty size the console gets for a `width` × `height` terminal — mirrors
/// `draw_exec`'s layout: borders (2) + footer (1) vertically, borders (2) +
/// horizontal padding (2) across.
pub fn exec_pty_size(width: u16, height: u16) -> (u16, u16) {
    (
        height.saturating_sub(3).max(2),
        width.saturating_sub(4).max(20),
    )
}

/// The inline execution console: the vt100 screen fed by the pty, rendered
/// cell-for-cell with its own colors — a terminal inside the panel. Typed
/// keys pass through to the running command.
fn draw_exec(frame: &mut Frame, area: Rect, app: &App, view: &crate::tui::app::ExecView) {
    let theme = &app.theme;
    let running = view.done.is_none();
    let title = if let Some(reason) = view.waiting {
        if area.width < 56 {
            " waiting for you ".to_string() // leaves room for the marker
        } else {
            format!(" waiting for you: {reason} ")
        }
    } else if running {
        format!(
            " paclens · {} {} ",
            app.exec_kind().words().0,
            app.spinner()
        )
    } else {
        format!(" paclens · {} finished ", app.exec_kind().words().1)
    };
    let block = focus_pane(theme, theme.glyphs.prose(title), true);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).split(inner);

    let screen = view.parser.screen();
    let back = screen.scrollback();
    let cursor = (running && back == 0 && !screen.hide_cursor()).then(|| screen.cursor_position());
    frame.render_widget(Paragraph::new(screen_lines(screen, cursor)), chunks[0]);

    let footer = if view.dashboard.is_some() && back == 0 {
        keys_line(
            theme,
            &[
                ("F4 / esc", "back to update"),
                (
                    "keys",
                    if running {
                        "pass through"
                    } else {
                        "scroll with arrows"
                    },
                ),
            ],
        )
    } else if back > 0 {
        let end = if running { "or type" } else { "or pgdn" };
        Line::styled(
            format!("{} {back} more below, wheel down {end}", theme.glyphs.down),
            theme.accent,
        )
    } else if running {
        keys_line(
            theme,
            &[
                ("keys", "pass through"),
                ("ctrl+c", "interrupt"),
                ("esc", "dashboard, keep running"),
            ],
        )
    } else {
        let arrows = format!("{}/{}", theme.glyphs.up, theme.glyphs.down);
        let back = if app.hold_console() { "F2" } else { "any key" };
        let mut keys = vec![(back, "back to the dashboard"), (&arrows, "scroll")];
        if app.restart_ready {
            keys.insert(0, ("S", "restart services"));
        }
        keys_line(theme, &keys)
    };
    frame.render_widget(Paragraph::new(footer), bottom_line(chunks[1]));
}

fn draw_update(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    view: &super::app::ExecView,
    d: &super::dashboard::Dashboard,
) {
    use super::dashboard::Focus;
    use crate::executor::StepStatus;
    let t = &app.theme;
    let g = t.glyphs;
    let [sources, phases, work, footer] = dash_panes(area, app, true);
    let install = app.exec_kind() == crate::tui::app::ExecKind::Install;
    let what = if install { "Install" } else { "Update" };
    let news = match (view.done.is_some(), install) {
        (true, _) => format!("{what} report"),
        (false, true) => "Installing".into(),
        (false, false) => "Updating".into(),
    };
    let mut news = Line::from(Span::styled(news, t.focus));
    if let Some((exited, total)) = view.progress.filter(|_| view.done.is_none()) {
        news.push_span(Span::styled(format!("   {exited}/{total} steps"), t.dim));
    }
    draw_title(frame, area, t, news);
    let active = d.foreground.and_then(|i| d.lanes.get(i));
    let pacman = active.is_some_and(|l| l.pacman) && d.pacman.is_some();
    let run = &d.run;
    let question = matches!(d.focus, Focus::Password | Focus::Proceed | Focus::Ask);
    let mut link = None;
    let body = work_area(area, app);
    if !sources.is_empty() && !work.is_empty() {
        let pane = focus_pane(t, " Sources ", false).padding(Padding::ZERO);
        let table = pane.inner(sources);
        frame.render_widget(pane, sources);
        link = match install {
            true => super::search::draw_steps(frame, table, t, d),
            false => render_table(frame, table, app, Some(d)),
        };
        render_phases(frame, phases, t, d);
    }
    let title = if question {
        let who = active.map_or("", |l| l.source_id.as_str());
        let who = if d.focus == Focus::Password {
            "sudo"
        } else {
            who
        };
        format!(" {who}: input needed ").replace(" : ", " ")
    } else if view.done.is_some() {
        " Result ".into()
    } else {
        active.map_or(" Activity ".into(), |l| {
            format!(" {} ", g.prose(l.name.clone()))
        })
    };
    let pane = focus_pane(t, title, true);
    let mut content = pane.inner(body);
    frame.render_widget(pane, body);
    // The question keeps its place under whatever it is about.
    let screen = view.parser.screen();
    let asked = question.then(|| question_rows(t, d, screen, content.width));
    if let Some(rows) = &asked {
        content.height = content.height.saturating_sub(rows.len() as u16 + 1);
    }
    if view.done.is_none() {
        link_panes(frame, t, sources, body, link);
    }
    let mut lines: Vec<Line<'static>> = vec![];
    let arrows = format!("{}{}", g.up, g.down);
    let mut keys = vec![("F4", "terminal"), ("esc", "hide"), ("ctrl+c", "interrupt")];
    if let Some(report) = &view.done {
        let failed = report.failed();
        let (label, style) = if report.executed() == 0 {
            ("Stopped", t.error)
        } else if failed > 0 && report.fatal(|id| app.ignores_failure(id)) == 0 {
            ("Finished with ignored failures", t.accent)
        } else if failed > 0 {
            (
                if install {
                    "Install failed"
                } else {
                    "Update failed"
                },
                t.error,
            )
        } else {
            ("Finished", t.success)
        };
        lines.push(Line::styled(
            format!(" {label} "),
            style.add_modifier(Modifier::BOLD | Modifier::REVERSED),
        ));
        lines.push(Line::default());
        for step in &report.steps {
            if let StepStatus::Failed { detail } = &step.status {
                lines.push(Line::styled(
                    format!("{}  {detail}", g.prose(step.label.clone())),
                    t.error,
                ));
            }
        }
        let error = d.error.iter().map(|l| Line::styled(l.clone(), t.primary));
        lines.extend(wrap_lines(error.collect(), content.width));
        lines.extend(d.notices.iter().map(|s| Line::styled(s.clone(), t.accent)));
        if report.executed() > 0 {
            lines.push(Line::styled(
                format!(
                    "{} succeeded   {failed} failed   {} skipped",
                    report.succeeded(),
                    report.skipped()
                ),
                t.primary,
            ));
            lines.push(Line::default());
            let reboot_reported = d.notices.iter().any(|s| s.starts_with("Reboot "));
            for note in run
                .needs_you()
                .into_iter()
                .filter(|n| {
                    !(reboot_reported && n.kind == crate::update_view::model::NoteKind::Reboot)
                        && matches!(
                            n.kind,
                            crate::update_view::model::NoteKind::Reboot
                                | crate::update_view::model::NoteKind::Rebuild
                                | crate::update_view::model::NoteKind::Pacnew
                        )
                })
                .take(5)
            {
                let text = match note.kind {
                    crate::update_view::model::NoteKind::Rebuild => {
                        let name = note.text.split_whitespace().last().unwrap_or_default();
                        format!("rebuild {name}")
                    }
                    _ => note.text.trim_start_matches("==> INFO: ").to_owned(),
                };
                lines.extend(wrap_lines(
                    vec![Line::styled(text, t.accent)],
                    content.width,
                ));
            }
        }
        keys = vec![
            ("F4", "terminal"),
            (if app.hold_console() { "F2" } else { "enter" }, "close"),
        ];
        if failed > 0 {
            keys.insert(0, ("p", "AI prompt"));
        }
        if app.restart_ready {
            keys.insert(0, ("S", "services"));
        }
    } else if d.focus == Focus::Password {
        if d.retry {
            lines.push(Line::styled("Sorry, try again.", t.error));
        } else {
            lines.push(Line::styled(
                format!("The {} needs your password.", what.to_lowercase()),
                t.primary,
            ));
        }
    } else if pacman && d.focus != Focus::Ask {
        lines = pacman_lines(app, d, content);
    } else {
        if active.is_none() && !question {
            let started = d.lanes.iter().any(|l| l.start.is_some());
            let text = if started {
                "Waiting for steps"
            } else if install {
                "Starting install"
            } else {
                "Starting update"
            };
            lines.push(Line::styled(text, t.title));
        }
        if let Some(lane) = active.filter(|_| !question) {
            lines = work_lines(t, lane, view.stalled(), content.width.into());
        }
        // Then the end of their own output.
        let command = active.map_or("", |l| l.command.as_str());
        // Do not flash sudo's retry prompt as ordinary output while the
        // dashboard is still ignoring keys. Show it with the input field.
        let mut rows = if d.prime && !question && active.is_none() && !view.stalled() {
            Vec::new()
        } else {
            output_rows(screen, command)
        };
        if question {
            rows.pop();
            while rows.last().is_some_and(|l| l.width() == 0) {
                rows.pop();
            }
        }
        let mut room = usize::from(content.height).saturating_sub(lines.len());
        // The bar and the step are read from these: a glimpse is enough,
        // F4 has all of it.
        if !lines.is_empty() && active.is_some() {
            if active.is_some_and(|l| l.work.pct.is_some()) {
                rows.pop();
            }
            rows.retain(|l| l.width() > 0 && !crate::skin::is_meter(&l.to_string()));
            room = room.min(5);
        } else {
            rows = wrap_lines(rows, content.width);
        }
        lines.extend(rows.into_iter().rev().take(room).rev());
    }
    if view.waiting.is_some() && d.focus == Focus::Watch {
        lines.insert(0, Line::styled("Input needed   F4 terminal", t.accent));
    }
    let mut first = true;
    for l in d.lanes.iter().filter(|l| {
        d.focus == Focus::Watch
            && view.done.is_none()
            && l.start.is_some()
            && l.result.is_none()
            && !l.last.is_empty()
            && !active.is_some_and(|a| std::ptr::eq(a, *l))
    }) {
        if first {
            lines.push(Line::default());
            lines.push(Line::styled("In parallel", t.title));
            first = false;
        }
        let mut row = Line::from(Span::styled(
            format!("{}  ", g.prose(l.name.clone())),
            t.focus,
        ));
        let mut work = crate::skin::Work::default();
        work.live(&l.last);
        if let Some(pct) = work.pct {
            row.extend(pac_bar(t, pct, false, 16));
            row.push_span(Span::styled(format!(" {pct:>3}%"), t.primary));
        } else {
            row.push_span(Span::styled(l.last.clone(), t.dim));
        }
        lines.push(row);
    }
    if view.done.is_some() {
        lines = wrap_lines(lines, content.width);
    }
    if let Some(rows) = asked {
        let y = content.y + content.height.min(lines.len() as u16) + 1;
        let at = Rect::new(content.x, y, content.width, rows.len() as u16);
        frame.render_widget(Paragraph::new(rows).style(t.selected), at);
        let row = usize::from(screen.cursor_position().0);
        let line = screen.rows(0, screen.size().1).nth(row).unwrap_or_default();
        let line = line.trim_end().trim_end_matches(':');
        // What enter does right now.
        let enter = if line.ends_with("[Y/n]") {
            "yes"
        } else if line.ends_with("[y/N]") {
            "no"
        } else {
            "submit"
        };
        keys = vec![("enter", enter)];
        if d.focus == Focus::Proceed && run.packages.len() > plan_rows(area, app) {
            keys.push((&arrows, "scroll"));
        }
        keys.extend([("F4", "terminal"), ("esc", "hide"), ("ctrl+c", "interrupt")]);
    }
    frame.render_widget(Paragraph::new(lines), content);
    frame.render_widget(keys_line(t, &keys), footer);
}

/// Where a run shows its work: beside the sources, or alone when small.
fn work_area(area: Rect, app: &App) -> Rect {
    let [sources, phases, work, _] = dash_panes(area, app, true);
    if phases.is_empty() || sources.is_empty() || work.is_empty() {
        let top = title_rows(area, &app.theme);
        return Rect::new(area.x, area.y + top, area.width, area.height - top - 1);
    }
    work
}

/// Packages pacman's plan shows at once. The frame takes two rows, the
/// heading two, the question up to three.
pub fn plan_rows(area: Rect, app: &App) -> usize {
    usize::from(work_area(area, app).height.saturating_sub(7).max(1))
}

/// The line being answered, exactly as the tool printed it, with the typed
/// text and the cursor. A password does not echo: a star per key instead.
fn question_rows(
    t: &Theme,
    d: &super::dashboard::Dashboard,
    screen: &vt100::Screen,
    width: u16,
) -> Vec<Line<'static>> {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    let (row, col) = screen.cursor_position();
    let text = screen.contents_between(row, 0, row, col);
    let text = text.trim_end_matches('\n');
    let hidden = d.focus == super::dashboard::Focus::Password
        || (text.to_lowercase().contains("password") && text.trim_end().ends_with(':'));
    let stars = "*".repeat(if hidden { d.hidden } else { 0 });
    let gap = " ".repeat(usize::from(col).saturating_sub(text.width()).min(1));
    // By columns, not characters: a wide one takes two.
    let (mut shown, mut used) = (vec![String::new()], 0);
    for c in format!("{text}{gap}{stars} ").chars() {
        let wide = c.width().unwrap_or(0);
        if used + wide > usize::from(width.max(1)) {
            shown.push(String::new());
            used = 0;
        }
        used += wide;
        if let Some(row) = shown.last_mut() {
            row.push(c);
        }
    }
    let mut rows: Vec<_> = shown
        .into_iter()
        .map(|row| Line::styled(row, t.selected))
        .collect();
    if let Some(span) = rows.last_mut().and_then(|l| l.spans.last_mut()) {
        span.content.to_mut().pop();
    }
    if let Some(last) = rows.last_mut() {
        let cursor = t.selected.add_modifier(Modifier::REVERSED);
        last.push_span(Span::styled(" ", cursor));
    }
    // A long answer keeps its end in view.
    rows.split_off(rows.len().saturating_sub(2))
}

/// A tool's output since its command, as the terminal shows it.
fn output_rows(screen: &vt100::Screen, command: &str) -> Vec<Line<'static>> {
    let mut rows = screen_lines(screen, None);
    rows.truncate(usize::from(screen.cursor_position().0) + 1);
    for line in &mut rows {
        while let Some(last) = line.spans.last_mut() {
            if last.style != Style::default() && !last.content.trim().is_empty() {
                break;
            }
            let end = last.content.trim_end().len();
            last.content.to_mut().truncate(end);
            if end > 0 {
                break;
            }
            line.spans.pop();
        }
    }
    let header = |l: &Line| l.to_string().strip_prefix(":: ") == Some(command);
    if let Some(at) = rows.iter().rposition(header) {
        rows.drain(..=at);
    }
    rows
}

fn render_phases(frame: &mut Frame, area: Rect, t: &Theme, d: &super::dashboard::Dashboard) {
    use crate::update_view::model::{PhaseKind, PhaseState};
    let pane = subpane(t, " pacman phases ");
    let inner = pane.inner(area);
    frame.render_widget(pane, area);
    if !d.lanes.iter().any(|l| l.pacman) {
        frame.render_widget(Span::styled("No pacman step", t.dim), inner);
        return;
    }
    // pacman is gone: its last hook ended with it.
    let over = d
        .lanes
        .iter()
        .any(|l| l.pacman && l.result == Some(crate::executor::StepStatus::Succeeded));
    let compact = inner.height < 7;
    let mut lines = Vec::new();
    let mut active = 0;
    for p in &d.run.phases {
        if compact && p.kind == PhaseKind::Sync {
            continue;
        }
        let merged = compact && p.kind == PhaseKind::Plan;
        let label = if merged {
            "Sync & plan"
        } else {
            phase_name(p.kind)
        };
        let state = if over && p.state == PhaseState::Running {
            PhaseState::Done
        } else if merged && d.run.current() == Some(PhaseKind::Sync) {
            PhaseState::Running
        } else {
            p.state
        };
        if state == PhaseState::Running {
            active = lines.len();
        }
        let value = match state {
            PhaseState::Pending => Span::styled("waiting", t.dim),
            PhaseState::Done => Span::styled("done", t.success),
            PhaseState::Running => Span::styled(
                p.share()
                    .map_or_else(|| "running".into(), |pct| format!("{pct}%")),
                t.focus,
            ),
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{label:<14}"), t.dim),
            value,
        ]));
    }
    let offset = (active + 1).saturating_sub(inner.height as usize);
    frame.render_widget(Paragraph::new(lines).scroll((offset as u16, 0)), inner);
}

fn pacman_lines(app: &App, d: &super::dashboard::Dashboard, content: Rect) -> Vec<Line<'static>> {
    use crate::update_view::model::{PhaseKind as K, PhaseState};
    use crate::update_view::render::duration;
    let t = &app.theme;
    let g = t.glyphs;
    let run = &d.run;
    let mut lines = Vec::new();
    let phase = run.phases.iter().find(|p| p.state == PhaseState::Running);
    let Some(kind) = run.current() else {
        return vec![
            Line::styled("pacman", t.title),
            Line::raw(run.lines.last().cloned().unwrap_or_default()),
        ];
    };
    let count = phase
        .filter(|p| p.kind != K::Plan)
        .and_then(|p| p.total.map(|n| format!("   {} / {n}", p.done)))
        .unwrap_or_default();
    // The plan is its own heading.
    if kind != K::Plan || run.packages.is_empty() {
        let title = format!("{}{count}", phase_name(kind));
        lines.push(Line::styled(title, t.title));
    }
    let width = usize::from(content.width);
    let meter = |pct: u8| {
        let still = !run.in_flight.is_empty() && run.in_flight.iter().all(|f| f.stalled);
        meter(t, pct, still && kind == K::Download, width)
    };
    match kind {
        K::Plan => {
            let total = run.packages.len();
            let room = usize::from(content.height.saturating_sub(2).max(1));
            let start = d.offset.min(total.saturating_sub(room));
            let size = |what: &str| {
                let found = run.totals.iter().find(|(label, _)| label.contains(what));
                found.map(|(_, size)| size.clone())
            };
            let mut head = format!("{total} packages");
            if total > room {
                head = format!("{}-{} of {head}", start + 1, start + room);
            }
            for (what, words) in [("Download", "download"), ("Net Upgrade", "net change")] {
                let part = size(what).map_or(String::new(), |s| format!("   {s} {words}"));
                if head.len() + part.len() <= width {
                    head += &part;
                }
            }
            lines.push(Line::styled(head, t.dim));
            lines.push(Line::default());
            const SIZE: usize = 13;
            let sizes = width >= 44 && run.packages.iter().any(|p| p.download.is_some());
            for p in run.packages.iter().skip(start).take(room) {
                let new = p.new.as_deref().unwrap_or(g.dash);
                let old = p.old.as_deref().unwrap_or("");
                let mut row =
                    version_spans(t, &p.name, old, new, width - if sizes { SIZE } else { 0 });
                if sizes {
                    let size = p.download.as_deref().unwrap_or("");
                    row.push(Span::styled(format!("{size:>SIZE$}"), t.primary));
                }
                lines.push(Line::from(row));
            }
        }
        K::Download => {
            if let Some(p) = phase {
                if let Some(pct) = p.pct {
                    lines.push(meter(pct));
                }
                if lines.len() < 5
                    && let Some(detail) = &p.detail
                {
                    lines.push(Line::styled(detail.clone(), t.primary));
                }
                if p.pct == Some(100) {
                    return lines;
                }
            }
            lines.push(Line::default());
            for (index, f) in run.in_flight.iter().enumerate() {
                if run.in_flight[index + 1..]
                    .iter()
                    .any(|other| other.name == f.name)
                {
                    continue;
                }
                if f.pct == 100 {
                    continue;
                }
                let (bytes, rate, _) = f.parts();
                let info = if f.queued {
                    "queued".into()
                } else if f.stalled {
                    "stalled".into()
                } else {
                    if width < 52 {
                        format!("{:>3}%  {rate:>11}", f.pct)
                    } else {
                        format!("{:>3}%  {bytes}  {rate}", f.pct)
                    }
                };
                let room = width.saturating_sub(info.chars().count() + 1).clamp(1, 18);
                let name = if f.name.chars().count() > room {
                    format!(
                        "{}{}",
                        f.name.chars().take(room - 1).collect::<String>(),
                        g.ellipsis
                    )
                } else {
                    f.name.clone()
                };
                let mut row = vec![Span::styled(format!("{name:room$} "), t.primary)];
                if width >= 66 && t.colored() && !f.queued {
                    row.extend(pac_bar(t, f.pct, f.stalled, width - 50));
                    row.push(Span::raw("  "));
                }
                row.push(Span::styled(info, t.primary));
                lines.push(Line::from(row));
            }
        }
        K::PostHooks | K::PreHooks => {
            let hooks = if kind == K::PostHooks {
                &run.post_hooks
            } else {
                &run.pre_hooks
            };
            if let Some(h) = hooks
                .iter()
                .rev()
                .find(|h| h.started.is_some() && h.ended.is_none())
            {
                lines.push(Line::default());
                lines.extend(wrap_lines(
                    vec![Line::styled(
                        h.desc
                            .as_ref()
                            .or(h.file.as_ref())
                            .cloned()
                            .unwrap_or_default(),
                        t.primary,
                    )],
                    content.width,
                ));
                if let (Some(start), Some(at)) = (d.pacman, h.started) {
                    let med = h
                        .median
                        .map(|m| {
                            let secs = std::time::Duration::from_secs(m.secs);
                            format!("   median {}", duration(secs))
                        })
                        .unwrap_or_default();
                    let elapsed = start.elapsed().saturating_sub(at);
                    let timing = Line::styled(
                        format!("{}  {} elapsed{med}", app.spinner(), duration(elapsed)),
                        t.focus,
                    );
                    lines.push(timing);
                }
            }
        }
        K::Packages => {
            let live = run.live_package.as_ref();
            let live = live.map(|(verb, name, pct)| Line::raw(format!("{verb} {name}  {pct}%")));
            lines.extend(phase.and_then(|p| p.share()).map(meter));
            lines.extend(live);
            // The newest on top: the list is longer than the pane.
            for p in run.packages.iter().rev().filter(|p| p.done).take(3) {
                lines.push(Line::styled(format!("{} {}", g.check, p.name), t.success));
            }
        }
        K::Checks => {
            if let Some((name, pct)) = &run.live_check {
                lines.push(meter(*pct));
                lines.push(Line::raw(name.clone()));
            }
        }
        K::Sync => {
            let mut dbs: Vec<_> = run.db_live.iter().collect();
            dbs.sort_by_key(|(name, _)| *name);
            for (name, (pct, detail)) in dbs {
                lines.push(Line::raw(format!("{name:<14} {pct:>3}%  {detail}")));
            }
        }
    }
    lines
}

/// Pac-Man in this theme's colours, `width` columns.
fn pac_bar(t: &Theme, pct: u8, still: bool, width: usize) -> Vec<Span<'static>> {
    use crate::skin::{Mouth, Part, bar};
    let mouth = if still { Mouth::Wait } else { Mouth::Chew };
    bar(pct, width, mouth, t.colored())
        .into_iter()
        .map(|(part, text)| {
            let style = match part {
                Part::Track => t.dim,
                Part::Pac => t.accent.add_modifier(Modifier::BOLD),
                Part::Full => t.success,
            };
            Span::styled(text, style)
        })
        .collect()
}

/// ` 45%  ────ᗧ ·  ·  •`, the whole width.
fn meter(t: &Theme, pct: u8, still: bool, width: usize) -> Line<'static> {
    let label = format!("{pct:>3}%  ");
    let bar = pac_bar(t, pct, still, width.saturating_sub(label.len()));
    let mut line = Line::from(Span::styled(label, t.primary));
    line.extend(bar);
    line
}

/// A tool without a view of its own: what it is on, how far, what is done.
/// Empty until it says something `Work` can read.
fn work_lines(
    t: &Theme,
    lane: &super::dashboard::Lane,
    still: bool,
    width: usize,
) -> Vec<Line<'static>> {
    let w = &lane.work;
    let mut lines = Vec::new();
    if w.item.is_some() || w.step.is_some() {
        let name = w.item.clone().unwrap_or_else(|| lane.name.clone());
        let mut head = vec![Span::styled(name, t.title)];
        if let Some(step) = w.step {
            head.push(Span::styled(format!("   {step}"), t.focus));
        }
        if let Some(n) = w.total.filter(|n| *n > 1) {
            let at = (w.done.len() + 1).min(n);
            head.push(Span::styled(format!("   {at} / {n}"), t.dim));
        }
        lines.push(Line::from(head));
    }
    lines.extend(w.pct.map(|pct| meter(t, pct, still, width)));
    lines.extend(w.detail.clone().map(|d| Line::styled(d, t.primary)));
    for name in w.done.iter().rev().take(3) {
        lines.push(Line::styled(
            format!("{} {name}", t.glyphs.check),
            t.success,
        ));
    }
    if !lines.is_empty() {
        lines.push(Line::default());
    }
    lines
}

fn phase_name(kind: crate::update_view::model::PhaseKind) -> &'static str {
    use crate::update_view::model::PhaseKind::*;
    match kind {
        Sync => "Sync",
        Plan => "Plan",
        Download => "Download",
        Checks => "Checks",
        PreHooks => "Pre-hooks",
        Packages => "Packages",
        PostHooks => "Post-hooks",
    }
}

/// Flatten a vt100 screen into styled lines, grouping same-style runs. The
/// cursor cell renders reversed so prompts (sudo password) show where they
/// are.
fn screen_lines(screen: &vt100::Screen, cursor: Option<(u16, u16)>) -> Vec<Line<'static>> {
    let (rows, cols) = screen.size();
    let mut lines = Vec::with_capacity(rows as usize);
    for r in 0..rows {
        let mut spans: Vec<Span> = Vec::new();
        let mut run = String::new();
        let mut run_style = Style::default();
        for c in 0..cols {
            let (mut style, text) = match screen.cell(r, c) {
                Some(cell) => {
                    let s = cell.contents();
                    (
                        vt_style(cell),
                        if s.is_empty() {
                            " ".to_string()
                        } else {
                            s.to_string()
                        },
                    )
                }
                None => (Style::default(), " ".to_string()),
            };
            if cursor == Some((r, c)) {
                style = style.add_modifier(Modifier::REVERSED);
            }
            if style == run_style {
                run.push_str(&text);
            } else {
                if !run.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut run), run_style));
                }
                run_style = style;
                run = text;
            }
        }
        if !run.is_empty() {
            spans.push(Span::styled(run, run_style));
        }
        lines.push(Line::from(spans));
    }
    lines
}

/// vt100 cell attributes → ratatui style (exact passthrough of the child's
/// own colors; the theme only owns the chrome around the screen).
fn vt_style(cell: &vt100::Cell) -> Style {
    fn color(c: vt100::Color) -> Option<ratatui::style::Color> {
        match c {
            vt100::Color::Default => None,
            vt100::Color::Idx(i) => Some(ratatui::style::Color::Indexed(i)),
            vt100::Color::Rgb(r, g, b) => Some(ratatui::style::Color::Rgb(r, g, b)),
        }
    }
    let mut style = Style::default();
    if let Some(fg) = color(cell.fgcolor()) {
        style = style.fg(fg);
    }
    if let Some(bg) = color(cell.bgcolor()) {
        style = style.bg(bg);
    }
    if cell.bold() {
        style = style.add_modifier(Modifier::BOLD);
    }
    if cell.italic() {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if cell.underline() {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if cell.inverse() {
        style = style.add_modifier(Modifier::REVERSED);
    }
    style
}

/// The prompt as rows of the view, cut at the width, so that nothing `y`
/// copies is off the screen; and the last row it can start at.
pub(super) fn prompt_rows(text: &str, area: Rect) -> (Vec<String>, u16) {
    let width = usize::from(area.width.saturating_sub(4).max(1));
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        for c in line.replace('\t', "    ").chars() {
            if Span::raw(row.as_str()).width() + Span::raw(c.to_string()).width() > width {
                rows.push(std::mem::take(&mut row));
            }
            row.push(c);
        }
        rows.push(row);
    }
    let shown = usize::from(area.height.saturating_sub(3).max(1));
    let limit = u16::try_from(rows.len().saturating_sub(shown)).unwrap_or(u16::MAX);
    (rows, limit)
}

/// The commands the picks come to, wrapped: what enter runs.
fn restart_commands(app: &App, view: &RestartView, width: u16) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let plan = view.plan();
    if plan.is_empty() {
        return vec![Line::styled("nothing picked", theme.dim)];
    }
    let tool = app.privilege_tool();
    let mut lines = Vec::new();
    if crate::executor::sudo::worth_priming(&plan, tool) {
        let mut auth = format!("root  {} (authenticate)", super::exec::PRIME);
        if let Some(interval) = app.sudo_interval() {
            auth.push_str(&format!(
                "  {} every {}s",
                super::exec::REFRESH,
                interval.as_secs()
            ));
        }
        lines.push(Line::styled(auth, theme.accent));
    }
    for step in &plan.steps {
        let argv = crate::executor::effective_command(step, tool);
        let (who, style) = match step.privileged {
            true => ("root", theme.accent),
            false => ("user", theme.primary),
        };
        let command = crate::format::display_command(&argv);
        lines.push(Line::styled(format!("{who}  {command}"), style));
    }
    wrap_lines(lines, width)
}

/// Rows the screen keeps beside the commands: a sentence, a gap, three
/// services, a gap and the keys.
const RESTART_CHROME: usize = 7;

/// Are all the commands on screen? Enter works only then.
pub(super) fn restart_fits(area: Rect, app: &App) -> bool {
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        return false;
    }
    let inner = panel(&app.theme, "").inner(area);
    app.restart.as_ref().is_some_and(|view| {
        restart_commands(app, view, inner.width).len() + RESTART_CHROME <= inner.height.into()
    })
}

fn draw_restart(frame: &mut Frame, area: Rect, app: &App, view: &RestartView) {
    let theme = &app.theme;
    let block = panel(theme, " restart services ");
    let required = restart_commands(app, view, block.inner(area).width);
    let width = required.iter().map(Line::width).max().unwrap_or(0) + 4;
    let height = required.len() + RESTART_CHROME + 3;
    let area = centered(
        area,
        width.clamp(96, u16::MAX as usize) as u16,
        height.clamp(16, u16::MAX as usize) as u16,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut commands = required;
    if !restart_fits(area, app) {
        commands = vec![Line::styled(
            "enter blocked: enlarge or pick fewer",
            theme.error,
        )];
    }
    let [intro, _, list, _, preview, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(commands.len() as u16),
        Constraint::Length(1),
    ])
    .areas(inner);
    let about = "Still running old files. A restart interrupts them.";
    frame.render_widget(Line::styled(about, theme.dim), intro);

    let row = |i: usize, name: &str, note: String| {
        let mark = if view.picked[i] {
            theme.glyphs.check
        } else {
            " "
        };
        let style = if view.picked[i] {
            theme.success
        } else {
            theme.primary
        };
        Row::new(vec![
            Cell::from(Span::styled(format!("[{mark}] {name}"), style)),
            Cell::from(Span::styled(note, theme.dim)),
        ])
    };
    let mut rows: Vec<Row> = view
        .units
        .iter()
        .enumerate()
        .map(|(i, u)| row(i, &u.unit, u.processes.join(", ")))
        .collect();
    if view.picked.len() > view.units.len() {
        let note = "asks via checkservices".to_string();
        rows.push(row(view.units.len(), "system services", note));
    }
    let table = Table::new(
        rows,
        [Constraint::Percentage(55), Constraint::Percentage(45)],
    )
    .row_highlight_style(theme.selected)
    .highlight_symbol(theme.glyphs.pointer);
    let mut state = TableState::default().with_selected(Some(view.cursor));
    frame.render_stateful_widget(table, list, &mut state);
    let below = view
        .picked
        .len()
        .saturating_sub(state.offset() + list.height as usize);
    if below > 0 || !view.kept.is_empty() {
        let mut notes = Vec::new();
        if below > 0 {
            notes.push(format!("{} {below} more", theme.glyphs.down));
        }
        if !view.kept.is_empty() {
            notes.push(crate::planner::kept_note(&view.kept));
        }
        let rect = Rect::new(list.x, list.bottom(), list.width, 1);
        frame.render_widget(Line::styled(notes.join("   "), theme.dim), rect);
    }
    frame.render_widget(Paragraph::new(commands), preview);
    let keys = [
        ("space", "pick"),
        ("a", "all"),
        ("enter", "restart"),
        ("esc", "back"),
    ];
    frame.render_widget(Paragraph::new(keys_line(theme, &keys)), footer);
}

/// Everything `y` would copy, before it does (design P1, #84).
fn draw_prompt(frame: &mut Frame, area: Rect, app: &App, view: &crate::tui::app::PromptView) {
    let theme = &app.theme;
    let block = panel(theme, " prompt for an AI chat · nothing is sent ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let (rows, limit) = prompt_rows(&view.text, area);
    let top = view.top.min(limit);
    let lines: Vec<Line> = rows
        .into_iter()
        .skip(usize::from(top))
        .take(usize::from(body.height))
        .map(|row| Line::styled(row, theme.primary))
        .collect();
    frame.render_widget(Paragraph::new(lines), body);
    let line = if view.copied {
        // A terminal does not answer whether it took it.
        Line::styled(
            "Sent to the clipboard. Empty? paclens transcript --prompt | wl-copy",
            theme.accent,
        )
    } else {
        let g = theme.glyphs;
        let updown = format!("{}{}", g.up, g.down);
        let mut line = keys_line(
            theme,
            &[("y", "copy"), (&updown, "scroll"), ("q/esc", "close")],
        );
        if limit > top {
            let more = format!("   {} {} more", g.down, limit - top);
            line.push_span(Span::styled(more, theme.dim));
        }
        line
    };
    frame.render_widget(Paragraph::new(line), footer);
}

/// The inline log viewer: the newest update log, scrollable like a pager.
fn draw_log(frame: &mut Frame, area: Rect, app: &App, view: &crate::tui::app::LogView) {
    let theme = &app.theme;
    let block = panel(theme, " paclens · update log ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).split(inner);

    let lines: Vec<Line> = view
        .lines
        .iter()
        .map(|l| Line::from(Span::styled(l.clone(), theme.primary)))
        .collect();
    let total = lines.len();
    let top = total
        .saturating_sub(chunks[0].height as usize)
        .saturating_sub(view.scroll);
    frame.render_widget(
        Paragraph::new(lines).scroll((top.min(u16::MAX as usize) as u16, 0)),
        chunks[0],
    );

    let g = theme.glyphs;
    let updown = format!("{}{}", g.up, g.down);
    let mut spans = keys_line(
        theme,
        &[
            (&updown, "scroll"),
            ("pgup/pgdn", "page"),
            ("q/esc", "close"),
        ],
    )
    .spans;
    let below = total.saturating_sub(top + chunks[0].height as usize);
    if below > 0 {
        spans.push(Span::styled(
            format!("   {} {below} more", g.down),
            theme.dim,
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), chunks[1]);
}

// ---------------------------------------------------------------------------
// Dashboard
// ---------------------------------------------------------------------------

/// Review gets the full terminal, even when the overview uses a narrower measure.
fn draw_dashboard(frame: &mut Frame, area: Rect, app: &App) -> Option<crate::model::ActionPlan> {
    let theme = &app.theme;
    let plan = app.update_plan();
    if app.scan_settled() && app.armed.as_ref() == Some(&plan) {
        return draw_review(frame, area, app, &plan);
    }
    if app.scan_settled() && app.dash_source().is_none() && !app.exec_hidden() {
        frame.render_widget(
            Line::styled(" No package sources to show.", theme.primary),
            area,
        );
        frame.render_widget(
            keys_line(theme, &[("r", "refresh"), ("?", "keys"), ("q", "quit")]),
            bottom_line(area),
        );
        return None;
    }
    let [sources, attention, updates, footer] = dash_panes(area, app, false);
    // The checkboxes carry the normal case; only an exception gets words.
    let scope = if !app.scan_settled() {
        String::new()
    } else if plan.is_empty() {
        "nothing to run".into()
    } else if app.db_lock().blocks(&plan) {
        "blocked by pacman db".into()
    } else if app.rows().iter().any(|r| r.enabled == Some(false)) {
        let n = plan.source_count();
        format!("{n} source{} selected", if n == 1 { "" } else { "s" })
    } else {
        String::new()
    };
    let mut line = match app.exec().and_then(|v| v.progress) {
        Some((exited, total)) if app.exec_hidden() => Line::from(vec![
            Span::styled(
                match app.exec_kind() {
                    crate::tui::app::ExecKind::Install => "Installing",
                    _ => "Updating",
                },
                theme.focus,
            ),
            Span::styled(format!("   {exited}/{total} steps"), theme.dim),
        ]),
        _ => summary_line(app),
    };
    if !scope.is_empty() {
        line.push_span(Span::styled(format!("   {scope}"), theme.primary));
    }
    draw_title(frame, area, theme, line);
    let mut row = None;
    if !sources.is_empty() {
        let pane = focus_pane(theme, " Sources ", app.dash_focus() == DashPane::Sources)
            .border_style(if app.dash_focus() == DashPane::Attention {
                theme.border
            } else {
                theme.focus
            })
            .padding(Padding::ZERO);
        let table = pane.inner(sources);
        frame.render_widget(pane, sources);
        row = render_table(frame, table, app, None);
    }
    if !attention.is_empty() {
        render_system_pane(frame, attention, app);
    }
    if !updates.is_empty() {
        render_updates_pane(frame, updates, app, !sources.is_empty());
        link_panes(frame, theme, sources, updates, row);
    }
    // Flash and lock explanations temporarily replace the key strip.
    let lock_note = app
        .db_lock()
        .explain(app.privilege_tool())
        .map(|s| theme.glyphs.prose(s));
    let waiting = app
        .exec()
        .and_then(|v| v.waiting)
        .map(|why| format!("input needed: {why} / u open"));
    let border = match waiting.as_deref().or(app.flash()).or_else(|| {
        if lock_note.is_some() {
            return None;
        }
        app.aur_notice.as_deref().or_else(|| {
            app.review_later
                .then_some("Update findings ready - c cleanup")
        })
    }) {
        Some(flash) => Some((flash, theme.accent)),
        None => lock_note.as_deref().map(|n| (n, theme.error)),
    };
    if let Some((flash, style)) = border {
        let hint = theme.glyphs.prose(format!(" {flash} "));
        let w = (hint.chars().count() as u16).min(area.width.saturating_sub(4));
        let rect = Rect {
            x: area.x + 2,
            y: area.bottom().saturating_sub(1),
            width: w,
            height: 1,
        };
        frame.render_widget(Paragraph::new(Line::from(Span::styled(hint, style))), rect);
    } else {
        let mut hints = dashboard_key_rows(theme, footer.width as usize, 1);
        if app.dash_focus() != DashPane::Sources {
            let g = theme.glyphs;
            let vertical = format!("{}{}", g.up, g.down);
            let horizontal = format!("{}{}", g.left, g.right);
            let mut pairs = vec![
                (horizontal.as_str(), "pane"),
                ("esc", "sources"),
                ("enter", "open"),
                ("?", "keys"),
            ];
            if (app.dash_focus() == DashPane::Attention && attention_limit(area, app) > 0)
                || (app.dash_focus() == DashPane::Updates
                    && app
                        .dash_source()
                        .is_some_and(|s| app.updates_for(&s.id).len() > 1))
            {
                pairs.insert(0, (vertical.as_str(), "scroll"));
            }
            hints = vec![keys_line(theme, &pairs)];
        }
        frame.render_widget(Paragraph::new(hints), footer);
    }
    None
}

/// Rows above the panes. A tall window has room for the big title and air
/// around it, so a terminal that clips its first row clips nothing.
pub(super) fn title_rows(area: Rect, theme: &Theme) -> u16 {
    if theme.colored() && area.width >= 78 && area.height >= 30 {
        4
    } else {
        1
    }
}

const WORDMARK: [&str; 2] = ["█▀█ ▄▀█ █▀▀ █   █▀▀ █▄ █ █▀", "█▀▀ █▀█ █▄▄ █▄▄ ██▄ █ ▀█ ▄█"];

/// The name, and the one line worth reading beside it.
pub(super) fn draw_title(frame: &mut Frame, area: Rect, theme: &Theme, news: Line<'static>) {
    let big = title_rows(area, theme) > 1;
    let mut lines = vec![Line::styled(" paclens   ", theme.title)];
    if big {
        lines = WORDMARK
            .iter()
            .map(|row| Line::styled(format!(" {row}   "), theme.focus))
            .collect();
    }
    if let Some(last) = lines.last_mut() {
        last.spans.extend(news.spans);
    }
    let head = Rect::new(
        area.x,
        area.y + u16::from(big),
        area.width,
        lines.len() as u16,
    );
    frame.render_widget(Paragraph::new(lines), head);
}

/// Keep home, mouse hit testing and the live table on the same grid. The lower
/// left pane takes the rows its text needs and Sources gets the rest.
fn dash_panes(area: Rect, app: &App, live: bool) -> [Rect; 4] {
    let [_, body, footer] = Layout::vertical([
        Constraint::Length(title_rows(area, &app.theme)),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let footer = bottom_line(footer);
    if body.width < 78 || body.height < 14 {
        let mut panes = [Rect::default(), Rect::default(), Rect::default(), footer];
        panes[match app.dash_focus() {
            DashPane::Sources => 0,
            DashPane::Attention => 1,
            DashPane::Updates => 2,
        }] = body;
        return panes;
    }
    let width = ((u32::from(body.width) * 45 / 100) as u16).clamp(39, 62);
    let [left, right] =
        Layout::horizontal([Constraint::Length(width), Constraint::Min(1)]).areas(body);
    let table = app.scan().visible_sources().count() as u16 + 3;
    let text = if live {
        7 // pacman's phases
    } else {
        attention_lines(app, width - 4).len() as u16
    };
    let lower = (text + 2).min(body.height.saturating_sub(table).max(5));
    let [top, bottom] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(lower)]).areas(left);
    [top, bottom, right, footer]
}

fn panes_on_screen(area: Rect, app: &App) -> Option<[Rect; 4]> {
    app.armed.is_none().then(|| dash_panes(area, app, false))
}

/// The pane at a column and row of the dashboard, for the wheel.
pub(super) fn dash_pane_at(area: Rect, app: &App, x: u16, y: u16) -> Option<DashPane> {
    if app.screen() != Screen::Dashboard {
        return None;
    }
    let at = ratatui::layout::Position::new(x, y);
    let panes = panes_on_screen(area, app)?;
    let hit = panes.iter().position(|r| r.contains(at));
    Some(match hit {
        Some(1) => DashPane::Attention,
        Some(2) => DashPane::Updates,
        _ => DashPane::Sources,
    })
}

/// How far the attention pane can scroll.
pub(super) fn attention_limit(area: Rect, app: &App) -> usize {
    panes_on_screen(area, app).map_or(0, |[_, pane, ..]| {
        let inner = subpane(&app.theme, "").inner(pane);
        attention_lines(app, inner.width)
            .len()
            .saturating_sub(inner.height.into())
    })
}

fn draw_review(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    plan: &crate::model::ActionPlan,
) -> Option<crate::model::ActionPlan> {
    let theme = &app.theme;

    let block = panel(theme, " paclens ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (lines, complete) = command_lines(inner, app, plan);
    let width = lines.iter().map(Line::width).max().unwrap_or(0).max(60);
    let inner = if inner.width <= 76 && lines.len() + 6 >= usize::from(inner.height) {
        inner
    } else {
        centered(
            inner,
            width.min(inner.width as usize) as u16,
            (lines.len() + 4).min(inner.height as usize) as u16,
        )
    };
    let [heading, review, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    let key = app.review_key;
    let title = match key {
        "u" if !app.aur_holds.is_empty() => {
            format!("Review update    aur {} held", app.aur_holds.len())
        }
        "u" => "Review update".into(),
        "x" => "Review migration    backup before copy".into(),
        "R" if app.is_removal_armed() => "Remove source    verify the target first".into(),
        "R" => "Review removal".into(),
        "b" => "Review rebuild".into(),
        _ => "Review cache cleanup".into(),
    };
    frame.render_widget(Line::styled(title, theme.badge()), heading);
    frame.render_widget(Paragraph::new(lines), review);
    let mut hints = vec![("esc", "cancel")];
    if complete {
        hints.insert(0, (key, "run"));
    }
    frame.render_widget(keys_line(theme, &hints), footer);
    complete.then(|| plan.clone())
}

/// Reserve five rows for review headings, breathing room and keys. Never let an
/// overflow, including wrapped shell commands, become a partial preview.
pub(super) fn command_lines(
    area: Rect,
    app: &App,
    plan: &crate::model::ActionPlan,
) -> (Vec<Line<'static>>, bool) {
    use super::exec::{LOCK, PRIME, REFRESH};
    use crate::executor::{effective_command, skip_reason, sudo::lock_after};
    use crate::format::display_command;
    use unicode_width::UnicodeWidthChar;
    let key = app.review_key;
    let tool = app.privilege_tool();
    let mut lines = Vec::new();
    let mut push = |prefix: &str, style, command: &str| {
        let mut line = String::new();
        let mut label = Span::styled(prefix.to_owned(), style);
        let body = if matches!(prefix, "user  " | "root  ") {
            app.theme.primary
        } else {
            style
        };
        let mut used = prefix.len();
        for ch in command.chars() {
            let width = ch.width().unwrap_or(0);
            if used + width > area.width as usize {
                lines.push(Line::from(vec![
                    std::mem::take(&mut label),
                    Span::styled(std::mem::take(&mut line), body),
                ]));
                used = 0;
            }
            line.push(ch);
            used += width;
        }
        lines.push(Line::from(vec![label, Span::styled(line, body)]));
    };
    if !plan.is_empty() {
        push(
            "",
            app.theme.focus,
            &format!("{key} again runs these, any other key cancels"),
        );
    }
    if key == "u"
        && let Some(line) = app.scan().estimate_line(plan)
    {
        push("", app.theme.accent, &line);
    }
    if crate::executor::sudo::worth_priming(plan, tool) {
        let mut auth = format!("{PRIME} (authenticate)");
        if let Some(interval) = app.sudo_interval() {
            auth.push_str(&format!("  {REFRESH} every {}s", interval.as_secs()));
        }
        // No row of its own: every source has to fit in 80x24.
        if let Some(step) = lock_after(plan, tool).and_then(|i| plan.steps.get(i)) {
            let after = match step.kind {
                crate::model::ActionKind::Restart => "restarts",
                _ => step.source_id.as_str(),
            };
            auth.push_str(&format!("  {LOCK} after {after}"));
        }
        push("root  ", app.theme.accent, &auth);
    }
    for step in &plan.steps {
        let skipped = skip_reason(step, tool).is_some();
        let (prefix, style) = if skipped {
            ("skip (no privilege tool) ", app.theme.error)
        } else if step.privileged {
            ("root  ", app.theme.accent)
        } else {
            ("user  ", app.theme.dim)
        };
        let mut command = display_command(&effective_command(step, tool));
        let parallel = key == "i" || key == "u" && app.parallel();
        if parallel && crate::executor::runs_in_background(step, tool) {
            command.push_str(" &");
        }
        push(prefix, style, &command);
    }
    let complete = lines.len() <= usize::from(area.height.saturating_sub(5));
    if !complete {
        lines = vec![Line::styled(
            if key == "u" {
                "u blocked: enlarge or deselect sources"
            } else {
                "blocked: enlarge to see all commands"
            },
            app.theme.error,
        )];
    }
    (lines, complete)
}

/// One styled key-hint line: the key bold, its label dim, dim bullets between.
pub(super) fn keys_line(theme: &Theme, pairs: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, (key, label)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" ".repeat(HINT_SEP), theme.dim));
        }
        spans.push(Span::styled((*key).to_string(), theme.key));
        spans.push(Span::styled(format!(" {label}"), theme.dim));
    }
    Line::from(spans)
}

/// One key hint: the key as displayed, and what it does.
type KeyHint<'a> = (&'a str, &'a str);

/// Columns between two hints on a row — the spaces `keys_line` draws.
const HINT_SEP: usize = 2;

/// Columns one hint occupies: key + space + label.
fn hint_width((key, label): KeyHint<'_>) -> usize {
    key.chars().count() + 1 + label.chars().count()
}

/// Wrap hints across rows of `width` columns, preserving their order. A hint
/// wider than the pane on its own is skipped — there is nothing sensible to
/// render for it.
fn wrap_hints<'a>(hints: &[KeyHint<'a>], width: usize) -> Vec<Vec<KeyHint<'a>>> {
    let mut rows: Vec<Vec<KeyHint<'a>>> = Vec::new();
    let mut row: Vec<KeyHint<'a>> = Vec::new();
    let mut used = 0;
    for &hint in hints {
        let w = hint_width(hint);
        if w > width {
            continue;
        }
        if row.is_empty() {
            row.push(hint);
            used = w;
        } else if used + HINT_SEP + w <= width {
            row.push(hint);
            used += HINT_SEP + w;
        } else {
            rows.push(std::mem::take(&mut row));
            row.push(hint);
            used = w;
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

/// Fit ranked hints into at most `max_rows` rows, dropping the least useful
/// first (highest rank goes first).
///
/// Hints keep their *display* order — only which ones survive depends on the
/// rank — so a narrow pane reads the same way a wide one does, with fewer
/// entries. Nothing is ever clipped: a dropped hint beats half a word.
fn fit_hints<'a>(
    ranked: &[(u8, KeyHint<'a>)],
    width: usize,
    max_rows: usize,
) -> Vec<Vec<KeyHint<'a>>> {
    let mut keep = ranked.to_vec();
    loop {
        let hints: Vec<KeyHint<'a>> = keep.iter().map(|&(_, hint)| hint).collect();
        let rows = wrap_hints(&hints, width);
        if rows.len() <= max_rows {
            return rows;
        }
        let Some(at) = keep
            .iter()
            .enumerate()
            .max_by_key(|(_, (rank, _))| *rank)
            .map(|(i, _)| i)
        else {
            return Vec::new();
        };
        keep.remove(at);
    }
}

/// The dashboard key hints in display order, each with a drop rank.
///
/// `u update` is rank 0 and never drops — running the update is what the
/// tool is for. `q quit` is next safest to keep, since a user who cannot find
/// the exit is stuck. `L log` goes first: it is the least urgent thing on the
/// screen and the log is reachable again from anywhere.
fn dashboard_hints(arrows: &str) -> [(u8, KeyHint<'_>); 9] {
    [
        (0, ("u", "update")),
        (3, ("/", "search")),
        (4, (arrows, "move")),
        (3, ("enter", "open")),
        (3, ("space", "toggle")),
        (5, ("a", "auto")),
        (6, ("T", "theme")),
        // `?` is the one that must survive: it shows every key the footer
        // had no room for.
        (1, ("?", "keys")),
        (2, ("q", "quit")),
    ]
}

/// The dashboard key hints, wrapped to whatever the keys pane actually has.
fn dashboard_key_rows(theme: &Theme, width: usize, max_rows: usize) -> Vec<Line<'static>> {
    let g = theme.glyphs;
    let arrows = [g.up, g.down, g.left, g.right].concat();
    fit_hints(&dashboard_hints(&arrows), width, max_rows)
        .iter()
        .map(|row| keys_line(theme, row))
        .collect()
}

/// A section heading with one column of padding.
fn subpane(theme: &Theme, title: &'static str) -> Block<'static> {
    focus_pane(theme, title, false)
}

/// Run the selected row through both borders into the pane that is about it.
pub(super) fn link_panes(
    frame: &mut Frame,
    theme: &Theme,
    left: Rect,
    right: Rect,
    row: Option<u16>,
) {
    let Some(y) = row.filter(|_| !left.is_empty() && !right.is_empty()) else {
        return;
    };
    let style = theme
        .focus
        .fg
        .map_or(theme.selected, |c| theme.selected.fg(c));
    let cells = if theme.colored() {
        ["━", "▶"]
    } else {
        ["-", ">"]
    };
    for (x, symbol) in [left.right() - 1, right.x].into_iter().zip(cells) {
        frame.buffer_mut()[(x, y)]
            .set_symbol(symbol)
            .set_style(style);
    }
}

pub(super) fn focus_pane(theme: &Theme, title: impl Into<String>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_set(theme.border_set)
        .border_style(if focused { theme.focus } else { theme.border })
        .title(Span::styled(
            if focused && !theme.colored() {
                format!("[{}]", title.into().trim())
            } else {
                title.into()
            },
            if focused {
                theme.badge()
            } else {
                theme.pane_title
            },
        ))
        .padding(Padding::horizontal(1))
}

/// `part` of `whole` as a thin bar of `width` columns, in half steps. Any
/// part shows, and only the whole fills it (design §3).
fn ratio_bar(style: Style, rest: Style, part: u64, whole: u64, width: usize) -> Vec<Span<'static>> {
    use crate::glyphs::{HALF, STROKE, TRACK};
    if width == 0 || whole == 0 || part > whole {
        return Vec::new();
    }
    let steps = width * 2;
    let filled = (u128::from(part) * steps as u128 / u128::from(whole.max(1))) as usize;
    let filled = match part {
        0 => 0,
        _ if part >= whole => steps,
        _ => filled.clamp(1, steps - 1),
    };
    let half = if filled % 2 == 1 { HALF } else { "" };
    let empty = width - filled.div_ceil(2);
    vec![
        Span::styled(format!("{}{half}", STROKE.repeat(filled / 2)), style),
        Span::styled(TRACK.repeat(empty), rest),
    ]
}

/// How much of the start of `new` is unchanged from `old`, in bytes, ending
/// where a version part does: `1.92.0` to `1.93.0` keeps `1.`.
fn same_version_start(old: &str, new: &str) -> usize {
    let mut kept = 0;
    for ((i, a), b) in new.char_indices().zip(old.chars()) {
        if a != b {
            break;
        }
        if !a.is_alphanumeric() {
            kept = i + a.len_utf8();
        }
    }
    kept
}

/// Width of an attention row's label; the bullet and its space add two.
const KV_LABEL: usize = 14;

/// The mirror row's value: the host after the lag when the whole of it fits
/// in `room` columns, never a cut one (#6).
fn mirror_value(label: String, host: &str, room: usize) -> String {
    let long = format!("{label} · {host}");
    if long.chars().count() <= room {
        long
    } else {
        label
    }
}

/// System pane: cache size, orphans, overlaps, scan age — the analyzer's
/// dashboard debut (design §13 "dashboard enrichment").
fn render_system_pane(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let focused = app.dash_focus() == DashPane::Attention;
    let mut pane = focus_pane(theme, " Attention ", focused);
    let inner = pane.inner(area);
    let lines = attention_lines(app, inner.width);
    let top = app
        .attention_scroll
        .min(lines.len().saturating_sub(inner.height as usize));
    let below = lines.len().saturating_sub(top + inner.height as usize);
    if below > 0 {
        pane = pane.title(
            Line::styled(format!(" {} {below} more ", theme.glyphs.down), theme.dim)
                .right_aligned(),
        );
    }
    frame.render_widget(pane, area);
    frame.render_widget(Paragraph::new(lines).scroll((top as u16, 0)), inner);
}

/// How much a pane hides, on its bottom border.
fn more_below(frame: &mut Frame, area: Rect, theme: &Theme, below: usize) {
    if below == 0 {
        return;
    }
    let hint = format!(" {} {below} more ", theme.glyphs.down);
    let w = hint.chars().count() as u16;
    if area.width > w + 2 {
        let rect = Rect::new(area.right() - w - 2, area.bottom() - 1, w, 1);
        frame.render_widget(Paragraph::new(Span::styled(hint, theme.dim)), rect);
    }
}

fn attention_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let kv = |label: &str, value: String, style: Style| {
        Line::from(vec![
            Span::styled(format!("{:w$}", label, w = KV_LABEL), theme.dim),
            Span::styled(theme.glyphs.prose(value), style),
        ])
    };
    let mut found: Vec<Line<'static>> = Vec::new();
    // First among the findings: `u` will not run past it (#5).
    if let Some(label) = app.db_lock().label() {
        found.push(kv("pacman db", label, theme.error));
    }
    let since = crate::analyzer::news::last_upgrade(app.history_transactions());
    let news = crate::analyzer::news::relevant(app.scan(), since);
    if let Some(first) = news.first() {
        let more = if news.len() > 1 {
            format!(" +{}", news.len() - 1)
        } else {
            String::new()
        };
        found.push(kv("news", format!("{}{more}", first.package), theme.accent));
    }
    let mirror = crate::analyzer::mirror::verdict(app.scan().mirror.as_ref());
    if let (Some(label), crate::analyzer::mirror::Verdict::Behind { host, .. }) =
        (mirror.label(), &mirror)
    {
        let room = (width as usize).saturating_sub(KV_LABEL);
        found.push(kv(
            "core mirror",
            mirror_value(label, host, room),
            theme.accent,
        ));
    }
    let commands = app.scan().shadows.len();
    if commands > 0 {
        let unit = if commands == 1 { "command" } else { "commands" };
        found.push(kv(
            "duplicates",
            format!("{commands} {unit} [o]"),
            theme.primary,
        ));
    }
    let blocked = crate::analyzer::outranked::arch_mismatch(app.scan());
    if !blocked.is_empty() {
        let repos: Vec<&str> = blocked.iter().map(|(r, _)| r.as_str()).collect();
        found.push(kv(
            "update blocked",
            format!("{} arch not accepted", repos.join(", ")),
            theme.error,
        ));
    }
    let reboot = app.reboot_status();
    if let Some(label) = reboot.label() {
        let style = if reboot.is_due() {
            theme.accent
        } else {
            theme.dim
        };
        found.push(kv("reboot", label.into(), style));
    }
    match app.stale_counts() {
        (0, 0) => {}
        (0, apps) => found.push(kv(
            "services",
            format!("{apps} app{} to reopen", if apps == 1 { "" } else { "s" }),
            theme.dim,
        )),
        (services, _) => {
            let mut line = kv("services", format!("{services} stale   "), theme.accent);
            line.push_span(Span::styled("S", theme.key));
            line.push_span(Span::styled(" restart", theme.dim));
            found.push(line);
        }
    }
    // `-Syu` skips these silently, every time (#78).
    let stranded = app.stranded_count();
    if stranded > 0 {
        found.push(kv(
            "stranded",
            format!("{stranded} no repo can reach"),
            theme.accent,
        ));
    }
    let unowned = app.unowned_packages().len();
    if unowned > 0 {
        found.push(kv("no repository", unowned.to_string(), theme.accent));
    }
    let pacfiles = app.pacfiles().len();
    if pacfiles > 0 {
        found.push(kv(
            "config files",
            format!("{pacfiles} to merge"),
            theme.accent,
        ));
    }
    let orphans = app.orphan_count();
    if orphans > 0 {
        found.push(kv("orphans", orphans.to_string(), theme.primary));
    }
    if let Some(r) = app
        .scan()
        .cache_sizes
        .pacman_cache_reclaimable_bytes
        .filter(|r| *r > 0)
    {
        let value = crate::format::human_bytes(r);
        found.push(kv("reclaimable", value, theme.primary));
    }
    let overlaps = app.overlaps().len();
    if overlaps > 0 {
        found.push(kv("overlaps", overlaps.to_string(), theme.primary));
    }
    let mut lines = Vec::new();
    if app.exec_hidden() {
        lines.push(kv(
            "update",
            "running · u to show".to_string(),
            theme.accent,
        ));
    }
    if let Some((outcome, failed)) = app.last_run() {
        let style = if failed { theme.error } else { theme.success };
        lines.push(kv("last run", outcome.to_string(), style));
        if failed {
            lines.push(kv("stuck?", "p for an AI prompt".to_string(), theme.accent));
        }
    }
    if found.is_empty() && app.scan_settled() {
        lines.push(Line::from(Span::styled("nothing".to_string(), theme.dim)));
    }
    lines.extend(found);
    if app.stale_update_counts() {
        lines.push(Line::from(Span::styled(
            "stale? install pacman-contrib",
            theme.accent,
        )));
    }
    // A fresh scan is the normal case. An old one is a finding.
    let age = chrono::Utc::now() - app.scan().scanned_at;
    if !app.is_scanning() && age > chrono::TimeDelta::hours(1) {
        lines.push(kv(
            "scanned",
            relative_time(app.scan().scanned_at),
            theme.accent,
        ));
    }
    wrap_lines(lines, width)
}

/// A package and its versions in `width` columns. Short on room, the old
/// version goes first and then the end of the name.
fn version_spans(t: &Theme, name: &str, old: &str, new: &str, width: usize) -> Vec<Span<'static>> {
    let arrow = format!(" {} ", t.glyphs.arrow);
    let new_w = new.chars().count().max(1);
    let old_w = old.chars().count() + arrow.chars().count();
    let room = width.saturating_sub(new_w + 1);
    let show_old = name.chars().count() + old_w <= room;
    let name_w = room.saturating_sub(if show_old { old_w } else { 0 }).max(1);
    let name = if name.chars().count() > name_w {
        let start: String = name.chars().take(name_w - 1).collect();
        format!("{start}{}", t.glyphs.ellipsis)
    } else {
        name.to_owned()
    };
    let mut spans = vec![Span::styled(format!("{name:name_w$} "), t.primary)];
    if show_old {
        spans.push(Span::styled(old.to_owned(), t.dim));
        spans.push(Span::styled(arrow, t.dim));
    }
    if new.is_empty() {
        spans.push(Span::styled("?", t.dim));
    } else {
        let (same, changed) = new.split_at(same_version_start(old, new));
        spans.push(Span::styled(same.to_owned(), t.primary));
        spans.push(Span::styled(changed.to_owned(), t.accent));
    }
    spans
}

/// Pending-updates pane: grouped per source, capped per group.
fn render_updates_pane(frame: &mut Frame, area: Rect, app: &App, beside_sources: bool) {
    let theme = &app.theme;
    // The pane follows the sources cursor: only the selected source's
    // updates show (user decision 2026-07-08).
    let source = app.dash_source();
    let ups = source.map(|s| app.updates_for(&s.id)).unwrap_or_default();
    // Alone on a small window, nothing else says whose updates these are.
    let title = match source.filter(|_| !beside_sources) {
        Some(s) => format!(" {} updates ", s.id),
        None => " Updates ".into(),
    };
    // What to do about this source, in the pane that is about it (#17).
    let note = source
        .filter(|s| s.scan_error.is_none())
        .and_then(|s| {
            let note = app.selected_source_note()?;
            let prefix = format!("{}: ", s.id);
            Some(note.strip_prefix(&prefix).unwrap_or(&note).to_string())
        })
        .map(|n| {
            wrap_lines(
                vec![Line::styled(theme.glyphs.prose(n), theme.dim)],
                area.width.saturating_sub(4),
            )
        })
        .unwrap_or_default();
    let focused = app.dash_focus() == DashPane::Updates;
    let mut pane = focus_pane(theme, title, focused);
    // One frame colour for a source and its updates.
    if beside_sources && app.dash_focus() == DashPane::Sources {
        pane = pane.border_style(theme.focus);
    }
    let mut inner = pane.inner(area);
    let mut header = Rect::default();
    if !ups.is_empty() {
        let foot = note.len() as u16;
        if foot > 0 && inner.height > foot + 1 {
            let at = Rect::new(inner.x, inner.bottom() - foot, inner.width, foot);
            frame.render_widget(Paragraph::new(note.clone()), at);
            inner.height -= foot + 1;
        }
        let [head, list] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        header = head;
        inner = list;
        let last = (app.updates_scroll() + inner.height as usize).min(ups.len());
        let range = format!(" {}-{last} of {} ", app.updates_scroll() + 1, ups.len());
        pane = pane.title(Line::styled(range, theme.dim).right_aligned());
    }
    frame.render_widget(pane, area);

    if ups.is_empty() {
        let name = source.map(|s| s.id.to_string()).unwrap_or_default();
        // A source whose update check has not come back is not up to date;
        // it is unchecked, and the pane says which.
        let msg = if source.is_none() {
            if app.is_scanning() {
                "Detecting sources".into()
            } else {
                "No source selected".into()
            }
        } else if source.is_some_and(|s| s.scan_error.is_some()) {
            "Scan failed, L for the log".into()
        } else if app.is_scanning()
            && source.is_some_and(|s| s.available && !app.source_counted(&s.id))
        {
            format!("checking {name} for updates…")
        } else if source.is_some_and(|s| !s.available) {
            format!("{name} unavailable")
        } else if source.is_some_and(|s| s.updates_unknown()) {
            format!("{name} update check unavailable")
        } else if source.is_some_and(|s| s.counts_floor()) {
            // Not "up to date": nobody refreshed that index (#17).
            "No known updates".into()
        } else if source.is_none_or(|s| app.source_counted(&s.id)) {
            "No updates".into()
        } else {
            format!("checking {name} for updates…")
        };
        let mut lines = vec![Line::styled(theme.glyphs.prose(msg), theme.primary)];
        lines.extend(note);
        let rows = lines.len() as u16;
        frame.render_widget(
            Paragraph::new(lines).alignment(Alignment::Center),
            centered(inner, inner.width, rows),
        );
        return;
    }

    // The full list — ↑/↓ (j/k) scroll it while the pane has focus.
    let mut lines: Vec<Line> = Vec::new();
    // Sizes only where the tool reports them, and only with room to spare.
    const DOWNLOAD: usize = 13;
    const NET: usize = 14;
    let full = usize::from(inner.width);
    let download = full >= 44 && ups.iter().any(|u| u.size.download.is_some());
    let net = full >= 60 && ups.iter().any(|u| u.size.net.is_some());
    let width = full - usize::from(download) * DOWNLOAD - usize::from(net) * NET;
    let mut head = format!(
        "{:<w$}{:>7}",
        "Package",
        "Version",
        w = width.saturating_sub(7)
    );
    if download {
        head += &format!("{:>DOWNLOAD$}", "Download");
    }
    if net {
        head += &format!("{:>NET$}", "Net change");
    }
    frame.render_widget(Paragraph::new(head).style(theme.dim), header);
    for u in &ups {
        let (old, new) = (&u.current_version, &u.available_version);
        let mut spans = version_spans(theme, &u.package_name, old, new, width);
        if download {
            let text = u.size.download.map_or(String::new(), human_bytes);
            spans.push(Span::styled(format!("{text:>DOWNLOAD$}"), theme.primary));
        }
        if net {
            let text = u.size.net.map_or(String::new(), |b| {
                let sign = match b.signum() {
                    1 => "+",
                    -1 => "-",
                    _ => "",
                };
                format!("{sign}{}", human_bytes(b.unsigned_abs()))
            });
            spans.push(Span::styled(format!("{text:>NET$}"), theme.dim));
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(
        Paragraph::new(lines).scroll((app.updates_scroll() as u16, 0)),
        inner,
    );
}

fn summary_line(app: &App) -> Line<'static> {
    let theme = &app.theme;
    let updates = app.total_updates();
    let failed = app
        .scan()
        .visible_sources()
        .filter(|s| s.scan_error.is_some())
        .count();
    let unchecked: Vec<_> = app
        .scan()
        .visible_sources()
        .filter(|s| s.updates_unknown() && s.scan_error.is_none())
        .map(|s| s.id.as_str())
        .collect();
    let floor = app.scan().visible_sources().any(|s| s.counts_floor());
    let sep = theme.glyphs.bullet;
    let update_word = if updates == 1 { "update" } else { "updates" };
    if !app.scan_settled() {
        Line::from(Span::styled(
            format!(
                "{} checking for updates{}",
                app.spinner(),
                theme.glyphs.ellipsis
            ),
            theme.accent,
        ))
    } else if failed > 0 {
        let scan_word = if failed == 1 { "scan" } else { "scans" };
        Line::from(Span::styled(
            format!("{updates} {update_word} {sep} {failed} {scan_word} failed"),
            theme.accent,
        ))
    } else if !unchecked.is_empty() {
        Line::from(Span::styled(
            format!(
                "{updates} {update_word} {sep} {} unchecked",
                unchecked.join(", ")
            ),
            theme.accent,
        ))
    } else if floor {
        // Which sources are cached is in their rows (#17).
        Line::from(if updates == 0 {
            Span::styled("no known updates", theme.primary)
        } else {
            Span::styled(format!("{updates}+ {update_word}"), theme.accent)
        })
    } else if updates == 0 {
        Line::from(Span::styled("up to date", theme.success))
    } else {
        Line::from(Span::styled(
            format!("{updates} {update_word}"),
            theme.accent,
        ))
    }
}

/// How a source's steps are doing, the most urgent first.
pub(super) fn step_word(
    theme: &Theme,
    d: &super::dashboard::Dashboard,
    id: &str,
) -> (u8, &'static str, Style) {
    use crate::executor::StepStatus;
    d.lanes
        .iter()
        .filter(|l| l.source_id.as_str() == id)
        .map(|l| match (&l.result, l.start) {
            (Some(StepStatus::Failed { .. }), _) => (0, "failed", theme.error),
            (None, Some(_)) => (1, "running", theme.focus),
            (None, None) => (2, "waiting", theme.dim),
            (Some(StepStatus::Skipped { .. }), _) => (3, "skipped", theme.accent),
            (Some(StepStatus::Succeeded), _) => (4, "done", theme.success),
        })
        .min_by_key(|v| v.0)
        .unwrap_or((5, "no step", theme.dim))
}

fn render_table(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    live: Option<&super::dashboard::Dashboard>,
) -> Option<u16> {
    let current = live.map_or_else(
        || app.selected(),
        |d| {
            d.foreground.and_then(|i| d.lanes.get(i)).and_then(|l| {
                app.scan()
                    .visible_sources()
                    .position(|s| s.id == l.source_id)
            })
        },
    );
    let theme = &app.theme;
    let rows = app.rows();
    let installed_w = rows
        .iter()
        .filter_map(|r| r.installed)
        .map(|n| n.to_string().len())
        .max()
        .unwrap_or(5)
        .max(5) as u16;
    // A floor's `+` takes its own column, so the digits stay aligned (#17).
    let any_floor = rows.iter().any(|r| r.floor);
    let updates_w = rows
        .iter()
        .filter_map(|r| r.updates)
        .map(|n| n.to_string().len() + usize::from(any_floor))
        .max()
        .unwrap_or(4)
        .max(4) as u16;
    // Five gaps and the pointer use seven columns in the full table. Switch
    // before ratatui can squeeze a number into a misleading partial value.
    let full_width = 3 + 7 + installed_w.max(5) + updates_w.max(4) + 11 + 7;
    let compact = area.width < full_width;
    // Three more columns, when there are any, fit "read 1234/1713".
    let status_w = 11 + area.width.saturating_sub(full_width).min(5);

    if rows.is_empty() {
        frame.render_widget(
            Paragraph::new(if app.is_scanning() {
                "Detecting package sources"
            } else {
                "No package sources detected."
            })
            .style(theme.dim)
            .alignment(Alignment::Center),
            area,
        );
        return None;
    }

    let header = if compact {
        Row::new(vec![
            Cell::from("Source"),
            Cell::from(Line::from("Inst.").alignment(Alignment::Right)),
            Cell::from(Line::from("Upd.").alignment(Alignment::Right)),
        ])
    } else {
        Row::new(vec![
            Cell::from(""),
            Cell::from("Source"),
            Cell::from(Line::from("Inst.").alignment(Alignment::Right)),
            Cell::from(Line::from("Upd.").alignment(Alignment::Right)),
            Cell::from(if live.is_some() { "Step" } else { "Status" }),
        ])
    }
    .style(theme.dim);

    let source_name = |id: &str| {
        if id == "aur" && !app.aur_holds.is_empty() {
            format!("aur {} held", app.aur_holds.len())
        } else {
            id.to_owned()
        }
    };
    let name_width = if compact {
        area.width.saturating_sub(installed_w + updates_w + 4)
    } else {
        // Capped, so the counts stay close to their source.
        (7 + area.width.saturating_sub(full_width + status_w - 11)).min(20)
    };
    let body: Vec<Row> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let selected = current == Some(i);
            // "ok / not found", not "available": next to the UPDATES column
            // that read like "updates available" (wording chosen with the user).
            // A source carrying a note is flagged on its own row, whether or
            // not it still works — a stale pin leaves the aur source perfectly
            // functional, and without this the only hint lives behind the
            // cursor. The explanation stays in the system pane; this just says
            // there is one.
            let warned = app
                .scan()
                .source_warning(&crate::model::SourceId(r.id.clone()));
            let failed = app
                .scan()
                .sources
                .iter()
                .any(|s| s.id.as_str() == r.id && s.scan_error.is_some());
            // "no helper" rather than the generic "not found", but only when
            // the helper is actually the reason — a missing pacman takes the
            // aur source down too, and that is a different sentence.
            let status = match (r.available, warned) {
                (true, false) => Span::raw(""),
                (true, true) => Span::styled(format!("{} ok", theme.glyphs.warning), theme.accent),
                (false, warned) => {
                    // The same answer the CLI status table gives, from the
                    // same place (P5) — a source added later gets its state
                    // without either renderer learning its name.
                    let reason = app
                        .scan()
                        .unavailable_reason(&crate::model::SourceId(r.id.clone()));
                    match (warned, reason) {
                        (true, reason) => Span::styled(
                            format!("{} {}", theme.glyphs.warning, reason.unwrap_or("not found")),
                            theme.accent,
                        ),
                        // An explained limitation: the source lists fine, it
                        // just cannot check for updates. Grey "ok" — green
                        // would claim its update count meant something, and
                        // "not found" would claim it was missing while it is
                        // listing packages perfectly well. The glyph is the
                        // hollow one so the state reads without relying on
                        // the grey. The `—` in the updates column and the
                        // pane's note carry the rest.
                        (false, Some(reason)) => Span::styled(
                            format!("{} {reason}", theme.glyphs.unavailable),
                            theme.unavailable,
                        ),
                        (false, None) => Span::styled(
                            format!("{} not found", theme.glyphs.unavailable),
                            theme.unavailable,
                        ),
                    }
                }
            };
            // A count the scan has not produced yet is a dash, not a zero:
            // "nothing to update" and "not checked yet" are different answers
            // (design §3), and while scanning the row says which it is.
            // A cell whose lane is still out shows the climbing estimate,
            // which arrives through the `stale` path below. With nothing to
            // climb toward — a first run, with no previous scan — it is left
            // empty: a placeholder in a numeric column reads as a value.
            let waiting = |theme: &Theme| Span::styled(String::new(), theme.dim);
            // An estimate is drawn plainly: it is moving, and the row's
            // breathing "scanning" status is what says it is not settled.
            let approx = |n: usize, theme: &Theme| Span::styled(n.to_string(), theme.dim);
            let updates = if failed {
                Span::styled(theme.glyphs.dash, theme.dim)
            } else {
                // A cached index makes the count a floor (#17).
                let plus = match (r.floor, any_floor) {
                    (true, _) => "+",
                    (false, true) => " ",
                    (false, false) => "",
                };
                match (r.updates, r.stale) {
                    (Some(n), true) => Span::styled(format!("{n}{plus}"), theme.dim),
                    (Some(n), false) if n > 0 => Span::styled(format!("{n}{plus}"), theme.accent),
                    (Some(n), false) => Span::styled(format!("{n}{plus}"), theme.dim),
                    (None, _) => waiting(theme),
                }
            };
            let installed = if failed {
                Span::styled(theme.glyphs.dash, theme.dim)
            } else {
                match (r.installed, r.stale) {
                    (Some(n), true) => approx(n, theme),
                    (Some(n), false) => Span::styled(n.to_string(), theme.primary),
                    (None, _) => waiting(theme),
                }
            };
            // A row still being counted keeps its own dot and turns yellow —
            // the colour carries "pending", the same as it does for a pending
            // update. One animated spinner on a screen is a progress
            // indicator; one per row is a light show.
            // A row whose lane is still out says what the lane is doing,
            // with a count only where there is a real one (#61). Its numbers
            // hold at the last scan's until then.
            //
            // Unless the scan gave up: then the row is not scanning and its
            // numbers are the previous run's, which it has to say, or a dead
            // scan would leave stale counts wearing a green ok.
            let unfinished = r.updates.is_none() || r.stale;
            let id = crate::model::SourceId(r.id.clone());
            let settled = !failed && !unfinished && !warned;
            let status: Line<'static> = if settled && app.scan().reports_only(&id) {
                Line::styled("report only", theme.dim)
            } else if r.floor && !failed && !unfinished && !warned {
                Line::styled("cached", theme.accent)
            } else if failed {
                Line::from(Span::styled(
                    format!("{} scan failed", theme.glyphs.warning),
                    theme.error,
                ))
            } else {
                match (r.available, app.is_scanning(), unfinished) {
                    (true, true, true) => {
                        // Dot and word breathe together — one glowing cell, not a
                        // glowing dot beside a static label. Nothing moves across
                        // the screen, which is what the spinners did wrong.
                        let id = crate::model::SourceId(r.id.clone());
                        Line::from(Span::styled(
                            format!(
                                "{} {}",
                                app.spinner(),
                                app.phase_label(&id, status_w as usize - 2)
                            ),
                            theme.accent,
                        ))
                    }
                    // The scan gave up before this source answered. `unchecked`
                    // rather than `last scan`: what is wrong is that this run
                    // never looked, not that the old numbers are bad.
                    (true, false, true) => Line::from(Span::styled(
                        format!("{} unchecked", theme.glyphs.warning),
                        theme.accent,
                    )),
                    _ => Line::from(status),
                }
            };
            let status = if let Some(d) = live {
                // One source may own several steps (e.g. both Flatpak scopes).
                let (_, word, style) = step_word(theme, d, &r.id);
                Line::styled(word, style)
            } else {
                status
            };
            // Space toggles the source in/out of the plan; a clean source
            // has nothing to toggle and shows a dim dash.
            let toggle = match r.enabled {
                Some(true) => Span::styled(format!("[{}]", theme.glyphs.check), theme.primary),
                Some(false) => Span::styled("[ ]".to_string(), theme.dim),
                None => Span::styled(" - ".to_string(), theme.dim),
            };
            // The selected row is coloured here rather than by ratatui's
            // `row_highlight_style`, which patches the whole row's area and
            // would overwrite the breathing status with the selection hue —
            // the cursor would stop the animation wherever it landed.
            let mark = |span: Span<'static>| {
                if selected {
                    let style = span.style.patch(theme.selected);
                    Span::styled(span.content, style)
                } else {
                    span
                }
            };
            let name_style = if !r.available || r.enabled == Some(false) {
                theme.dim
            } else {
                theme.primary
            };
            let row_style = if selected {
                theme.selected
            } else {
                Style::new()
            };
            let name = |text: String| {
                let mut spans = vec![mark(Span::styled(text, name_style))];
                let room = (name_width as usize).saturating_sub(spans[0].width());
                let ratio = if app.is_scanning() {
                    app.phase_ratio(&crate::model::SourceId(r.id.clone()))
                        .filter(|_| unfinished)
                } else {
                    None
                };
                if theme.colored()
                    && room >= 11
                    && let Some((part, whole)) = ratio
                {
                    let width = 10;
                    spans.push(Span::raw(" ".repeat(room - width)));
                    spans.extend(ratio_bar(
                        theme.accent,
                        theme.border,
                        part as u64,
                        whole as u64,
                        width,
                    ));
                }
                Cell::from(Line::from(spans))
            };
            if compact {
                let marker = if failed || (r.available && !app.is_scanning() && unfinished) {
                    theme.glyphs.warning.to_string()
                } else if r.enabled == Some(true) {
                    format!("[{}]", theme.glyphs.check)
                } else if r.enabled == Some(false) {
                    "[ ]".to_string()
                } else if r.available {
                    theme.glyphs.available.to_string()
                } else {
                    theme.glyphs.unavailable.to_string()
                };
                Row::new(vec![
                    name(format!("{marker} {}", source_name(&r.id))),
                    Cell::from(Line::from(mark(installed)).alignment(Alignment::Right)),
                    Cell::from(Line::from(mark(updates)).alignment(Alignment::Right)),
                ])
                .style(row_style)
            } else {
                Row::new(vec![
                    Cell::from(mark(toggle)),
                    name(source_name(&r.id)),
                    Cell::from(Line::from(mark(installed)).alignment(Alignment::Right)),
                    Cell::from(Line::from(mark(updates)).alignment(Alignment::Right)),
                    Cell::from(status),
                ])
                .style(row_style)
            }
        })
        .collect();

    if area.width < installed_w + updates_w + 5 {
        frame.render_widget(Paragraph::new("Widen terminal for counts"), area);
        return None;
    }
    let widths = if compact {
        vec![
            Constraint::Length(name_width),
            Constraint::Length(installed_w),
            Constraint::Length(updates_w),
        ]
    } else {
        vec![
            Constraint::Length(3),
            Constraint::Length(name_width),
            Constraint::Length(installed_w.max(5)),
            Constraint::Length(updates_w.max(4)),
            Constraint::Length(status_w),
        ]
    };

    let table = Table::new(body, widths)
        .highlight_spacing(ratatui::widgets::HighlightSpacing::Always)
        .header(header)
        .column_spacing(1)
        // No `row_highlight_style`: the rows colour themselves (see above).
        // The pointer still comes from the selection.
        .highlight_symbol(theme.glyphs.pointer);

    let mut state = TableState::default();
    state.select(current);
    frame.render_stateful_widget(table, area, &mut state);
    let y = area.y + 1 + u16::try_from(current?.checked_sub(state.offset())?).ok()?;
    (y < area.bottom()).then_some(y)
}
/// The last row of `area`, one column in: key hints line up with the titles.
pub(super) fn bottom_line(area: Rect) -> Rect {
    Rect {
        x: area.x + 1,
        y: area.bottom().saturating_sub(1),
        width: area.width.saturating_sub(1),
        height: 1,
    }
}

// ---------------------------------------------------------------------------
// Overlap screen — advisory only, no actions
// ---------------------------------------------------------------------------

fn draw_overlaps(frame: &mut Frame, area: Rect, app: &App) {
    let area = centered(area, 144, area.height);
    let theme = &app.theme;
    let overlaps = app.overlaps();
    let title = if app.overlap_count() == 0 {
        " paclens · overlaps ".to_string()
    } else {
        format!(" paclens · overlaps ({}) ", app.overlap_count())
    };
    let inner = screen_body(frame, area, theme, title);

    if app.overlap_count() == 0 {
        frame.render_widget(
            Paragraph::new("No overlaps detected - no matching installs found")
                .style(theme.success)
                .alignment(Alignment::Center),
            centered(inner, inner.width, 1),
        );
        render_overlaps_footer(frame, bottom_line(inner), theme, false, false);
        return;
    }

    let chunks = Layout::vertical([
        Constraint::Length(
            (app.overlap_count() as u16 + 3).clamp(4, inner.height.saturating_sub(12).max(4)),
        ),
        Constraint::Min(1),
        Constraint::Length(1), // footer
    ])
    .split(inner);

    let commands = overlaps.is_empty();
    let header = Row::new(vec![
        Cell::from("Name"),
        Cell::from(if commands {
            "RUNS FIRST"
        } else if app.scan().shadows.is_empty() {
            "Native"
        } else {
            "Native / runs"
        }),
        Cell::from(if commands {
            "COPIES"
        } else if app.scan().shadows.is_empty() {
            "Flatpak"
        } else {
            "Flatpak / #"
        }),
        Cell::from("Confidence"),
        Cell::from("Matched via"),
    ])
    .style(theme.dim);
    let body: Vec<Row> = overlaps
        .iter()
        .map(|o| {
            let native = o
                .native_package
                .as_ref()
                .map(|p| p.version.clone())
                .unwrap_or_default();
            let flatpak = o
                .flatpak_app
                .as_ref()
                .map(|p| p.version.clone())
                .unwrap_or_default();
            Row::new(vec![
                Cell::from(Span::styled(o.display_name.clone(), theme.primary)),
                Cell::from(Span::styled(native, theme.dim)),
                Cell::from(Span::styled(flatpak, theme.dim)),
                Cell::from(confidence_span(o.confidence, theme)),
                Cell::from(Span::styled(o.match_method.to_string(), theme.dim)),
            ])
        })
        .chain(app.scan().shadows.iter().map(|shadow| {
            Row::new(vec![
                Cell::from(shadow.bin.clone()),
                Cell::from(match (shadow.runs(), &shadow.runs_dir) {
                    (Some(c), _) => c.source.as_str(),
                    (None, Some(_)) => "external",
                    (None, None) => "none on PATH",
                })
                .style(theme.accent),
                Cell::from(shadow.copies.len().to_string()),
                Cell::from(confidence_span(crate::model::Confidence::Confirmed, theme)),
                Cell::from("PATH"),
            ])
        }))
        .collect();
    let table = Table::new(
        body,
        [
            Constraint::Min(16),
            Constraint::Length(14),
            Constraint::Length(14),
            Constraint::Length(10),
            Constraint::Min(12),
        ],
    )
    .header(header)
    .column_spacing(2)
    .row_highlight_style(theme.selected)
    .highlight_symbol(theme.glyphs.pointer);
    let mut state = TableState::default();
    state.select(Some(app.overlap_cursor()));
    let pane = focus_pane(theme, " installs ", !app.is_migrate_open()).padding(Padding::ZERO);
    let body = pane.inner(chunks[0]);
    frame.render_widget(pane, chunks[0]);
    frame.render_stateful_widget(table, body, &mut state);

    if let Some(shadow) = app.selected_shadow() {
        let winner = match (&shadow.runs_dir, shadow.runs()) {
            (Some(dir), Some(copy)) => format!("{} ({dir}/{})", copy.source, shadow.bin),
            (Some(dir), None) => format!("{dir}/{} (outside listed copies)", shadow.bin),
            (None, _) => "none on PATH".into(),
        };
        let mut lines = vec![Line::styled(format!("PATH winner: {winner}"), theme.accent)];
        for c in &shadow.copies {
            let version = c
                .package
                .as_ref()
                .and_then(|name| {
                    app.scan()
                        .packages
                        .iter()
                        .find(|p| p.source_id.as_str() == c.source && &p.name == name)
                })
                .map(|p| p.version.as_str())
                .unwrap_or("version unknown");
            let path = if c.on_path { "" } else { " (off PATH)" };
            lines.push(Line::from(format!(
                "{}  {}  {version}  {}/{}{path}",
                c.source,
                c.package.as_deref().unwrap_or("?"),
                c.dir,
                shadow.bin
            )));
        }
        frame.render_widget(
            Paragraph::new(lines)
                .block(subpane(
                    theme,
                    " command copies | updater, package, version, location ",
                ))
                .wrap(ratatui::widgets::Wrap { trim: true }),
            chunks[1],
        );
        frame.render_widget(
            Paragraph::new(keys_line(
                theme,
                &[("j/k", "select"), ("esc", "back"), ("q", "quit")],
            )),
            bottom_line(chunks[2]),
        );
        return;
    }
    if app.is_migrate_open()
        && let Some(report) = app.migration_report()
    {
        render_migrate_pane(frame, chunks[1], app, &report);
    } else if let Some(overlap) = app.selected_overlap() {
        render_tradeoff_pane(frame, chunks[1], app, overlap);
    }
    render_overlaps_footer(
        frame,
        bottom_line(chunks[2]),
        theme,
        app.is_migrate_open(),
        app.is_removal_armed(),
    );
}

fn confidence_span(confidence: crate::model::Confidence, theme: &Theme) -> Span<'static> {
    use crate::model::Confidence;
    let style = match confidence {
        Confidence::Confirmed => theme.success,
        Confidence::Inferred => theme.accent,
        Confidence::Unknown => theme.error,
    };
    Span::styled(confidence.to_string(), style)
}

/// The design §9 tradeoff table for the selected overlap, plus the primary
/// heuristic and the flatpak profile path/size when one exists.
fn render_tradeoff_pane(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    o: &crate::model::OverlapCandidate,
) {
    use crate::model::PrimaryHeuristic;
    let theme = &app.theme;
    let pane = subpane(theme, " tradeoff ");
    let inner = pane.inner(area);
    frame.render_widget(pane, area);

    let t = &o.tradeoff;
    let native_name = o
        .native_package
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_default();
    let flatpak_name = o
        .flatpak_app
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_default();
    let profile = match (&t.flatpak_profile_path, t.flatpak_profile_size_bytes) {
        (Some(path), Some(bytes)) => {
            let size = crate::format::human_bytes(bytes);
            let full = format!("{} ({size})", path.display());
            if full.len() + 40 <= inner.width as usize {
                full
            } else {
                size
            }
        }
        _ => "none found".to_string(),
    };
    let primary = match t.likely_primary {
        PrimaryHeuristic::Native => Span::styled("native - explicitly installed", theme.success),
        PrimaryHeuristic::Flatpak => Span::styled("flatpak - profile has user data", theme.success),
        PrimaryHeuristic::Unknown => Span::styled("unknown - check both", theme.dim),
    };

    let row = |label: &str, native: String, flatpak: String| {
        Line::from(vec![
            Span::styled(format!("{label:13}"), theme.dim),
            Span::styled(format!("{native:27}"), theme.primary),
            Span::styled(flatpak, theme.primary),
        ])
    };
    let lines = vec![
        Line::from(vec![
            Span::styled(format!("{:13}", ""), theme.dim),
            Span::styled(format!("{:27}", "native"), theme.header),
            Span::styled("flatpak", theme.header),
        ]),
        row("package", native_name, flatpak_name),
        row(
            "version",
            t.native_version.clone().unwrap_or_default(),
            t.flatpak_version
                .clone()
                .unwrap_or_else(|| "unknown".into()),
        ),
        row(
            "updates",
            "pacman (rolling)".to_string(),
            "flatpak remote".to_string(),
        ),
        row("profile", "~/.config, ~/.local/share".to_string(), profile),
        row("sandboxing", "no".to_string(), "yes (portals)".to_string()),
        row(
            "integration",
            "full (dbus, theming)".to_string(),
            "portal-gated".to_string(),
        ),
        Line::from(vec![
            Span::styled(format!("{:13}", "primary"), theme.dim),
            primary,
        ]),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The migration advisory pane: Enter on an overlap swaps the
/// tradeoff pane for this. Per mapping two lines (from + to), then the
/// analyzer's warnings. Scroll the report before reviewing the copy.
fn render_migrate_pane(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    report: &crate::model::MigrationReport,
) {
    use crate::model::PathKind;
    let theme = &app.theme;
    let g = theme.glyphs;
    let title = format!(
        " migrate {} {} {} [{}] ",
        report.display_name,
        g.arrow,
        report.direction.target(),
        report.confidence,
    );
    let pane = focus_pane(theme, title, true);
    let inner = pane.inner(area);
    frame.render_widget(pane, area);

    let mut lines: Vec<Line> = Vec::new();
    if report.mappings.is_empty() {
        lines.push(Line::from(Span::styled(
            "no profile data found on either side - nothing to migrate",
            theme.dim,
        )));
    }
    for m in &report.mappings {
        let (from, from_bytes, to, to_bytes) = m.endpoints(report.direction);
        let mut spans = vec![
            Span::styled(format!("{:9}", m.kind.to_string()), theme.dim),
            Span::styled(from.to_string(), theme.primary),
        ];
        match from_bytes {
            Some(b) => spans.push(Span::styled(
                format!("  {}", crate::format::human_bytes(b)),
                theme.accent,
            )),
            None => spans.push(Span::styled("  (not present)", theme.dim)),
        }
        spans.push(Span::styled("  [", theme.dim));
        spans.push(confidence_span(m.confidence, theme));
        spans.push(Span::styled("]", theme.dim));
        lines.push(Line::from(spans));

        let to_span = if m.kind == PathKind::Cache {
            Span::styled("(skip - cache regenerates)", theme.dim)
        } else if let Some(b) = to_bytes {
            Span::styled(
                format!("{to}  (exists, {})", crate::format::human_bytes(b)),
                theme.accent,
            )
        } else {
            Span::styled(to.to_string(), theme.primary)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{:9}{} ", "", g.arrow), theme.dim),
            to_span,
        ]));
    }
    for w in &report.warnings {
        lines.push(Line::from(vec![
            Span::styled("! ", theme.accent),
            Span::styled(theme.glyphs.prose(w.clone()), theme.dim),
        ]));
    }

    render_report(frame, area, inner, theme, lines, app.migration_scroll);
}

fn render_overlaps_footer(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    migrate_open: bool,
    removal_armed: bool,
) {
    let g = theme.glyphs;
    let updown = format!("{}{}", g.up, g.down);
    let (mut line, note) = if removal_armed {
        (
            keys_line(
                theme,
                &[("R", "remove source"), ("esc", "keep it"), ("L", "log")],
            ),
            "   verify the target launched first",
        )
    } else if migrate_open {
        (
            keys_line(
                theme,
                &[
                    (&updown, "scroll"),
                    ("d", "flip direction"),
                    ("x", "copy"),
                    ("enter", "close"),
                    ("esc", "back"),
                ],
            ),
            "   backups first - nothing deleted",
        )
    } else {
        (
            keys_line(
                theme,
                &[
                    (&updown, "select"),
                    ("enter", "migrate report"),
                    ("esc", "back"),
                    ("q", "quit"),
                ],
            ),
            "   enter shows the migration report",
        )
    };
    if line.width() + Span::raw(note).width() <= area.width as usize {
        line.spans.push(Span::styled(note, theme.dim));
    } else if migrate_open && !removal_armed {
        line = keys_line(
            theme,
            &[
                (&updown, "scroll"),
                ("d", "flip"),
                ("x", "copy"),
                ("esc", "back"),
            ],
        );
        line.spans.push(Span::styled(note, theme.dim));
    }
    frame.render_widget(Paragraph::new(line), area);
}

// ---------------------------------------------------------------------------
// History screen (#8) — what past upgrades actually changed
// ---------------------------------------------------------------------------

/// Runs on the left, the selected one's packages on the right. The
/// panes follow the cursor rather than a mode: moving down the list changes
/// what the right pane shows, and ←/→ (or Enter) hands j/k to the other pane
/// so a 300-package upgrade can be scrolled.
fn draw_history(frame: &mut Frame, area: Rect, app: &App) {
    let area = centered(area, 144, area.height);
    let theme = &app.theme;
    let transactions = app.history_transactions();
    let title = if transactions.is_empty() {
        " paclens · history ".to_string()
    } else {
        let count = app.history_runs().len();
        format!(
            " paclens · history ({count} run{}) ",
            if count == 1 { "" } else { "s" }
        )
    };
    let inner = screen_body(frame, area, theme, title);

    let chunks = Layout::vertical([Constraint::Min(4), Constraint::Length(1)]).split(inner);

    if transactions.is_empty() {
        // Either the log is unreadable or the tail held nothing — both mean
        // there is nothing to show, and neither is a claim about the system.
        frame.render_widget(
            Paragraph::new("nothing in the pacman log tail to show")
                .style(theme.dim)
                .alignment(Alignment::Center),
            centered(chunks[0], chunks[0].width, 1),
        );
    } else {
        let panes = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(chunks[0]);
        render_transaction_pane(frame, panes[0], app);
        render_transaction_detail(frame, panes[1], app);
    }

    let g = theme.glyphs;
    let updown = format!("{}{}", g.up, g.down);
    let leftright = format!("{}{}", g.left, g.right);
    let mut footer = keys_line(
        theme,
        &[
            (&updown, "move"),
            (&leftright, "pane"),
            ("esc", "back"),
            ("q", "quit"),
        ],
    );
    footer.spans.push(Span::styled("   pacman only", theme.dim));
    frame.render_widget(Paragraph::new(footer), bottom_line(chunks[1]));
}

/// The transaction list, newest first. A `Table` carries the cursor so the
/// list scrolls itself — the same thing every other list on screen does.
fn render_transaction_pane(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let focused = app.history_focus() == crate::tui::app::HistoryPane::Transactions;
    let pane = focus_pane(theme, " runs ", focused);
    let inner = pane.inner(area);
    frame.render_widget(pane, area);

    let body: Vec<Row> = app
        .history_runs()
        .into_iter()
        .map(|run| {
            use crate::analyzer::history;
            let summary = theme.glyphs.prose(history::run_summary_compact(run));
            // The marker leads: a narrow pane truncates the tail, and
            // "did not complete" is the half of the row that matters.
            let incomplete = run.iter().any(|tx| tx.completed.is_none());
            let changes = if incomplete {
                Span::styled(
                    format!("{} did not complete - {summary}", theme.glyphs.warning),
                    theme.accent,
                )
            } else {
                Span::styled(summary, theme.primary)
            };
            let when = match history::run_started(run) {
                Some(at) => at.format("%Y-%m-%d %H:%M").to_string(),
                None => String::new(),
            };
            Row::new(vec![
                Cell::from(Span::styled(when, theme.dim)),
                Cell::from(Line::from(changes)),
            ])
        })
        .collect();
    let table = Table::new(body, [Constraint::Length(16), Constraint::Min(10)])
        .header(Row::new(vec![Cell::from("When"), Cell::from("Changed")]).style(theme.dim))
        .column_spacing(2)
        .row_highlight_style(theme.selected)
        .highlight_symbol(theme.glyphs.pointer);
    let mut state = TableState::default();
    state.select(Some(app.history_cursor()));
    frame.render_stateful_widget(table, inner, &mut state);
}

/// The selected transaction's packages, grouped by kind — removals first,
/// because a removal is what you are hunting when something broke, and it
/// would otherwise sit below three hundred upgrades.
fn render_transaction_detail(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let Some(run) = app.selected_run() else {
        return;
    };
    use crate::analyzer::history;
    let focused = app.history_focus() == crate::tui::app::HistoryPane::Packages;
    let title = match history::run_started(run) {
        Some(at) => format!(" {} ", at.format("%Y-%m-%d %H:%M")),
        None => " run ".to_string(),
    };
    let pane = focus_pane(theme, title, focused);
    let inner = pane.inner(area);
    frame.render_widget(pane, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    // A helper's run is many transactions; the row says so rather than
    // passing the grouping off as something the log stated (P3).
    if run.len() > 1 {
        let ended = history::run_ended(run)
            .map(|at| at.format("%H:%M").to_string())
            .unwrap_or_else(|| "?".to_string());
        lines.push(Line::from(Span::styled(
            format!("{} transactions, ending {ended}", run.len()),
            theme.dim,
        )));
    }
    let events = history::run_events(run);
    let event_count = events.len();
    for (kind, events) in history::grouped(&events) {
        let heading = format!("{} ({})", kind.label(), events.len());
        let mut group = vec![Span::styled(heading, theme.header)];
        if theme.colored() && inner.width as usize >= group[0].width() + 12 {
            group.push(Span::raw("  "));
            group.extend(ratio_bar(
                theme.primary,
                theme.border,
                events.len() as u64,
                event_count as u64,
                10,
            ));
        }
        lines.push(Line::from(group));
        for e in events {
            let versions = match (&e.from, &e.to) {
                (Some(from), Some(to)) => format!("{from} {} {to}", theme.glyphs.arrow),
                (_, Some(to)) => to.clone(),
                _ => String::new(),
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {}", e.name), theme.primary),
                Span::styled(format!("  {versions}"), theme.dim),
            ]));
        }
    }

    // Scroll in events, then wrap their versions. The app's cursor counts
    // logical lines, independent of the current terminal width.
    let height = inner.height as usize;
    let mut shown = wrap_lines(
        lines.into_iter().skip(app.history_scroll()).collect(),
        inner.width,
    );
    let hidden = shown.len().saturating_sub(height);
    shown.truncate(height);
    // The last visible row becomes the marker rather than sitting on top of
    // it — a hidden count that hides a package would be its own small lie.
    if hidden > 0 && !shown.is_empty() {
        let last = shown.len() - 1;
        shown[last] = Line::from(Span::styled(
            format!("{} {} more", theme.glyphs.down, hidden + 1),
            theme.dim,
        ));
    }
    frame.render_widget(Paragraph::new(shown), inner);
}

// ---------------------------------------------------------------------------
// Cleanup screen — one item at a time, never "clean everything"
// ---------------------------------------------------------------------------

fn draw_storage(frame: &mut Frame, area: Rect, app: &App) {
    let area = centered(area, 144, area.height);
    let t = &app.theme;
    let block = panel(t, " storage   /   exclusive packages and measured paths ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [list, detail, footer] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(if app.storage_detail { 3 } else { 0 }),
        Constraint::Length(1),
    ])
    .areas(inner);
    let max = app
        .storage
        .first()
        .and_then(|r| r.bytes)
        .unwrap_or_default();
    let width = (list.width / 4).min(28);
    let start = (app.storage_cursor + 1).saturating_sub(list.height as usize);
    let rows = app
        .storage
        .iter()
        .enumerate()
        .skip(start)
        .take(list.height as usize)
        .map(|(i, r)| {
            let bar = match r.bytes.filter(|_| max > 0) {
                None => Line::default(),
                Some(bytes) if t.colored() => {
                    Line::from(ratio_bar(t.primary, t.border, bytes, max, width as usize))
                }
                Some(bytes) => {
                    let n = u128::from(bytes) * u128::from(width) / u128::from(max);
                    Line::styled(t.glyphs.bar.repeat(n as usize), t.accent)
                }
            };
            let mark = if i == app.storage_cursor {
                t.glyphs.pointer
            } else {
                "  "
            };
            Row::new([
                Cell::from(format!(
                    "{mark}{:>11}",
                    r.bytes
                        .map(crate::format::human_bytes)
                        .unwrap_or_else(|| "unknown".into())
                )),
                Cell::from(bar),
                Cell::from(r.label.as_str()),
            ])
            .style(if i == app.storage_cursor {
                t.selected
            } else {
                t.primary
            })
        });
    if app.storage.is_empty() {
        frame.render_widget(Paragraph::new("No sizes recorded"), list);
        frame.render_widget(Paragraph::new(keys_line(t, &[("esc", "back")])), footer);
        return;
    } else {
        frame.render_widget(
            Table::new(
                rows,
                [
                    Constraint::Length(14),
                    Constraint::Length(width),
                    Constraint::Min(1),
                ],
            ),
            list,
        );
    }
    if app.storage_detail
        && let Some(r) = app.storage.get(app.storage_cursor)
    {
        frame.render_widget(
            Paragraph::new(r.detail.as_str())
                .style(t.accent)
                .wrap(ratatui::widgets::Wrap { trim: true }),
            detail,
        );
    }
    let mut keys = keys_line(
        t,
        &[
            ("j/k", "select"),
            (
                "enter",
                if app.storage_detail {
                    "hide details"
                } else {
                    "details"
                },
            ),
            ("esc", "back"),
        ],
    );
    keys.spans.push(Span::styled(
        format!("   {} / {}", app.storage_cursor + 1, app.storage.len()),
        t.accent,
    ));
    frame.render_widget(Paragraph::new(keys), footer);
}

fn draw_cleanup(frame: &mut Frame, area: Rect, app: &App) {
    let area = centered(area, 144, area.height);
    let theme = &app.theme;
    let orphans = app.cleanup_orphans();
    let mut title = if orphans.is_empty() {
        " paclens · cleanup ".to_string()
    } else {
        format!(" paclens · cleanup ({} orphans) ", orphans.len())
    };
    if let Some((outcome, _)) = app.last_run() {
        title.push_str(&outcome);
    }
    let inner = screen_body(frame, area, theme, title);

    let findings = app.findings();
    let inner = if let Some(item) = findings.get(app.finding) {
        let [head, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(inner);
        frame.render_widget(
            Paragraph::new(format!("{}/{}  {item}", app.finding + 1, findings.len()))
                .style(theme.accent),
            head,
        );
        body
    } else {
        inner
    };
    let chunks = Layout::vertical([Constraint::Min(4), Constraint::Length(1)]).split(inner);
    let panes = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(chunks[0]);

    render_orphan_pane(frame, panes[0], app);
    if app.is_cleanup_why_open() {
        render_cleanup_why_pane(frame, panes[1], app);
    } else {
        render_cache_pane(frame, panes[1], app);
    }

    let g = theme.glyphs;
    let updown = format!("{}{}", g.up, g.down);
    let mut hints = Vec::new();
    if findings.len() > 1 {
        hints.push(("n", "next"));
    }
    if !orphans.is_empty() {
        hints.push((
            "enter",
            if app.is_cleanup_why_open() {
                "close"
            } else {
                "why"
            },
        ));
    }
    if app.is_cleanup_why_open() {
        hints.push(("R", "remove"));
        hints.insert(0, (updown.as_str(), "select"));
    } else {
        if app.clean_pacman_plan().is_ok() {
            hints.push(("p", "pacman cache"));
        }
        if app.clean_aur_plan().is_ok() {
            hints.push(("a", "AUR cache"));
        }
    }
    hints.push(("esc", "back"));
    let footer = match app.flash() {
        Some(flash) => Line::styled(flash.to_string(), theme.accent),
        None => keys_line(theme, &hints),
    };
    frame.render_widget(Paragraph::new(footer), bottom_line(chunks[1]));
}

fn inventory_checked(app: &App, id: crate::model::SourceId) -> bool {
    app.scan_settled()
        && app.source_counted(&id)
        && app
            .scan()
            .sources
            .iter()
            .any(|s| s.id == id && s.available && s.scan_error.is_none())
}

/// Orphan candidates: dependency-installed, nothing requires them. Enter
/// opens the why pane before any suggestion is trusted.
fn render_orphan_pane(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let pane = focus_pane(theme, " orphans ", !app.is_cleanup_why_open());
    let inner = pane.inner(area);
    frame.render_widget(pane, area);

    let orphans = app.cleanup_orphans();
    if orphans.is_empty() {
        frame.render_widget(
            Paragraph::new(
                if inventory_checked(app, crate::model::SourceId::pacman()) {
                    "no orphan candidates"
                } else {
                    "no orphan candidates verified (unknown)"
                },
            )
            .style(theme.dim)
            .alignment(Alignment::Center),
            centered(inner, inner.width, 1),
        );
        return;
    }

    // Only as wide as the sizes it shows: the names need the rest.
    let size_w = orphans
        .iter()
        .filter_map(|name| app.orphan_size(name))
        .map(|b| crate::format::human_bytes(b).len())
        .max()
        .unwrap_or(4)
        .max(4) as u16;
    let body: Vec<Row> = orphans
        .iter()
        .map(|name| {
            let size = match app.orphan_size(name) {
                Some(b) => Span::styled(crate::format::human_bytes(b), theme.dim),
                None => Span::styled(theme.glyphs.dash, theme.dim),
            };
            let room = usize::from(inner.width.saturating_sub(size_w + 4));
            let label = if name.len() > room && room > 5 {
                format!(
                    "{}{}{}",
                    name.chars().take(room - 5).collect::<String>(),
                    theme.glyphs.ellipsis,
                    name.chars()
                        .skip(name.chars().count().saturating_sub(4))
                        .collect::<String>()
                )
            } else {
                name.clone()
            };
            let mut label = vec![Span::styled(label, theme.primary)];
            if app.built(name).is_some() {
                label.push(Span::styled("  build-only", theme.dim));
            }
            Row::new(vec![
                Cell::from(Line::from(label)),
                Cell::from(Line::from(size).alignment(Alignment::Right)),
            ])
        })
        .collect();
    let table = Table::new(body, [Constraint::Min(15), Constraint::Length(size_w)])
        .header(
            Row::new(vec![
                Cell::from("Name"),
                Cell::from(Line::from("Size").alignment(Alignment::Right)),
            ])
            .style(theme.dim),
        )
        .column_spacing(2)
        .row_highlight_style(theme.selected)
        .highlight_symbol(theme.glyphs.pointer);
    let mut state = TableState::default();
    state.select(Some(app.cleanup_cursor()));
    // What the selected one was for, when that was only a build (#34).
    let built = orphans.get(app.cleanup_cursor()).and_then(|n| app.built(n));
    let [list, note] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(u16::from(built.is_some())),
    ])
    .areas(inner);
    if let Some(built) = built {
        frame.render_widget(
            Paragraph::new(format!("only to build {}", built.join(", "))).style(theme.accent),
            note,
        );
    }
    frame.render_stateful_widget(table, list, &mut state);
}

/// Cache summary + the suggested commands, shown as copiable advisory text.
fn render_cache_pane(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let pane = subpane(theme, " cache ");
    let inner = pane.inner(area);
    frame.render_widget(pane, area);

    let kv = |label: &str, value: Vec<Span<'static>>| {
        let mut spans = vec![Span::styled(format!("{:17}", label), theme.dim)];
        spans.extend(value);
        Line::from(spans)
    };
    let sizes = &app.scan().cache_sizes;
    // Honesty rule (design §13, 2026-07-14): the total is mostly the
    // current-version tarballs paccache never touches — show what the
    // suggested command would actually free next to it.
    let pacman_cache = match (
        sizes.pacman_cache_bytes,
        sizes.pacman_cache_reclaimable_bytes,
    ) {
        (Some(b), Some(0)) => vec![
            Span::styled(crate::format::human_bytes(b), theme.accent),
            Span::styled(" (nothing to reclaim)", theme.dim),
        ],
        (Some(b), Some(r)) => vec![
            Span::styled(crate::format::human_bytes(b), theme.accent),
            Span::styled(
                format!(" ({} reclaimable)", crate::format::human_bytes(r)),
                theme.primary,
            ),
        ],
        (Some(b), None) => vec![
            Span::styled(crate::format::human_bytes(b), theme.accent),
            Span::styled(" (reclaim unknown)", theme.dim),
        ],
        (None, Some(r)) => vec![
            Span::styled("unknown", theme.dim),
            Span::styled(
                format!(" ({} reclaimable)", crate::format::human_bytes(r)),
                theme.primary,
            ),
        ],
        (None, None) => vec![Span::styled("unknown".to_string(), theme.dim)],
    };
    let (unused_count, unused_bytes) = app.unused_runtime_summary();
    let unused = if unused_count == 0 {
        Span::styled(
            if inventory_checked(app, crate::model::SourceId::flatpak()) {
                "none"
            } else {
                "unknown"
            },
            theme.dim,
        )
    } else {
        Span::styled(
            format!(
                "{unused_count} ({})",
                crate::format::human_bytes(unused_bytes)
            ),
            theme.accent,
        )
    };
    let orphan_bytes: u64 = app
        .cleanup_orphans()
        .iter()
        .filter_map(|n| app.orphan_size(n))
        .sum();

    let stale = app.stale_units();
    let unowned = app.unowned_packages();
    let mut lines = Vec::new();
    if matches!(
        app.reboot_status(),
        crate::analyzer::RebootStatus::Unknown { .. } | crate::analyzer::RebootStatus::NotRecorded
    ) {
        lines.push(kv("reboot", vec![Span::styled("unknown", theme.dim)]));
    }
    let mut cache = kv("pacman cache", pacman_cache);
    if theme.colored()
        && let (Some(part), Some(total)) = (
            sizes.pacman_cache_reclaimable_bytes,
            sizes.pacman_cache_bytes,
        )
        && cache.width() + 12 <= inner.width as usize
    {
        cache.spans.push(Span::raw("  "));
        cache
            .spans
            .extend(ratio_bar(theme.primary, theme.border, part, total, 10));
    }
    lines.push(cache);
    // Named for the helper actually in use — "paru build cache" on a machine
    // with only yay is a figure attributed to the wrong tool.
    let aur_helper = app.scan().aur_helper.helper();
    if let (Some(b), Some(helper)) = (sizes.aur_cache_bytes, aur_helper) {
        lines.push(kv(
            &format!("{} build cache", helper.bin()),
            vec![Span::styled(crate::format::human_bytes(b), theme.accent)],
        ));
    }
    lines.extend([
        kv("unused runtimes", vec![unused]),
        kv(
            "no repository",
            vec![if unowned.is_empty() {
                Span::styled(
                    if inventory_checked(app, crate::model::SourceId::pacman()) {
                        "none"
                    } else {
                        "unknown"
                    },
                    theme.dim,
                )
            } else {
                Span::styled(format!("{}", unowned.len()), theme.accent)
            }],
        ),
        kv(
            "stale services",
            vec![if stale.is_empty() {
                Span::styled(
                    if app.scan().services_checked {
                        "none seen (user)"
                    } else {
                        "unknown"
                    },
                    theme.dim,
                )
            } else {
                Span::styled(format!("{} [inferred]", stale.len()), theme.accent)
            }],
        ),
        kv(
            "config leftovers",
            vec![if app.pacfiles().is_empty() {
                Span::styled(
                    if app.scan().pacfiles_checked {
                        "none"
                    } else {
                        "unknown"
                    },
                    theme.dim,
                )
            } else {
                Span::styled(format!("{}", app.pacfiles().len()), theme.accent)
            }],
        ),
        kv(
            "orphans",
            vec![if app.cleanup_orphans().is_empty() {
                Span::styled(
                    if inventory_checked(app, crate::model::SourceId::pacman()) {
                        "none"
                    } else {
                        "unknown"
                    },
                    theme.dim,
                )
            } else {
                Span::styled(
                    format!(
                        "{} ({})",
                        app.cleanup_orphans().len(),
                        crate::format::human_bytes(orphan_bytes)
                    ),
                    theme.accent,
                )
            }],
        ),
        Line::default(),
        Line::from(Span::styled("suggested commands:", theme.dim)),
    ]);
    // Only suggest what would actually do something.
    if sizes.pacman_cache_reclaimable_bytes != Some(0) {
        for command in sizes.paccache.split(" && ").filter(|c| !c.is_empty()) {
            lines.push(Line::from(Span::styled(
                format!("  {command}"),
                theme.primary,
            )));
        }
    }
    if unused_count > 0 {
        lines.push(Line::from(Span::styled(
            "  flatpak uninstall --unused",
            theme.primary,
        )));
    }
    if let (Some(_), Some(helper)) = (sizes.aur_cache_bytes, aur_helper) {
        lines.push(Line::from(Span::styled(
            format!("  {}", helper.clean_command().join(" ")),
            theme.primary,
        )));
    }
    // A package no repo carries can never update, and nothing else on this
    // screen would say so (#77).
    if !unowned.is_empty() {
        for (who, n) in crate::analyzer::provenance::by_packager(&unowned) {
            lines.push(Line::from(Span::styled(
                format!("  {n} packaged by {who}, no repo"),
                theme.dim,
            )));
        }
    }

    // Inferred, so it says so: a deleted mapping proves the file changed,
    // not that anything is broken (#4).
    if !stale.is_empty() {
        for u in stale.iter().take(4) {
            if let Some(command) = u.restart_command() {
                lines.push(Line::from(Span::styled(
                    format!("  {command}"),
                    theme.primary,
                )));
            } else if u.unit.ends_with(".scope") {
                lines.push(Line::from(Span::styled(
                    "  log out and back in to refresh this session",
                    theme.accent,
                )));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("  {} - restart ends your session", u.unit),
                    theme.accent,
                )));
            }
        }
        if stale.len() > 4 {
            lines.push(Line::from(Span::styled(
                format!("  {} {} more", theme.glyphs.ellipsis, stale.len() - 4),
                theme.dim,
            )));
        }
    }

    // Merging a config is genuinely destructive, so this stays where the
    // trust ladder puts it: text you read, then run yourself (#2).
    let pacfiles = app.pacfiles();
    if !pacfiles.is_empty() {
        let diff = app.diff_program();
        lines.push(Line::from(Span::styled(
            format!("  {}", crate::analyzer::pacfiles::review_all_command(&diff)),
            theme.primary,
        )));
        // The newest few by name, so the list says *what* is waiting rather
        // than only how many. The rest are behind pacdiff above.
        for f in pacfiles.iter().take(3) {
            lines.push(Line::from(Span::styled(
                format!("  {} {}", f.kind.label(), f.base()),
                theme.dim,
            )));
        }
        if pacfiles.len() > 3 {
            lines.push(Line::from(Span::styled(
                format!("  {} {} more", theme.glyphs.ellipsis, pacfiles.len() - 3),
                theme.dim,
            )));
        }
    }
    if !app.cleanup_orphans().is_empty() {
        lines.push(Line::from(Span::styled(
            "  review each orphan - enter on the list",
            theme.dim,
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }),
        inner,
    );
}

/// The selected orphan's why report, in the same pane the cache summary
/// uses (Enter toggles between them).
fn render_cleanup_why_pane(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let pane = focus_pane(theme, " why ", true);
    let inner = pane.inner(area);
    frame.render_widget(pane, area);
    let Some(report) = app.cleanup_why_report() else {
        frame.render_widget(Paragraph::new("no selection").style(theme.dim), inner);
        return;
    };
    let lines = why_pane_lines(&report, theme, true, why_history(app, &report), inner.width);
    frame.render_widget(
        Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }),
        inner,
    );
}

// ---------------------------------------------------------------------------
// Package list + why side pane
// ---------------------------------------------------------------------------

/// Screen title, summary, two borders, column headings and footer, plus
/// the hold/filter note and the stacked preview when present.
pub fn pkg_body_rows(app: &App, area: Rect) -> usize {
    let notes = if app.pkg_source() == Some(&crate::model::SourceId::aur()) {
        exclusion_note(app).map_or(0, |n| n.lines().count())
            + usize::from(app.is_filter_active() || !app.pkg_filter().is_empty())
    } else {
        1
    };
    usize::from(area.height).saturating_sub(
        6 + notes
            + if area.width < SIDE_PANE_MIN_WIDTH {
                7
            } else {
                0
            },
    )
}

/// Lay out long prose once. The pager counts and paints these same rows.
/// Command previews already fit, so they never enter the wrapping path.
pub(super) fn wrap_lines(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    use unicode_width::UnicodeWidthStr;
    let mut rows = Vec::new();
    for line in lines {
        if line.width() <= usize::from(width) {
            rows.push(line);
            continue;
        }
        let cells: Vec<_> = line.styled_graphemes(Style::default()).collect();
        let mut rest = cells.as_slice();
        while !rest.is_empty() {
            let mut used = 0;
            let mut end = rest.len();
            let mut space = None;
            for (i, g) in rest.iter().enumerate() {
                used += g.symbol.width();
                if used > usize::from(width) {
                    end = space.unwrap_or(i).max(1);
                    break;
                }
                if g.symbol == " " {
                    space = Some(i + 1);
                }
            }
            let (row, next) = rest.split_at(end);
            // Large reverse-dependency lists can span hundreds of rows.
            // Keep one span per style run, not one allocation per character.
            let mut line = Line::default();
            for g in row {
                if let Some(last) = line.spans.last_mut()
                    && last.style == g.style
                {
                    last.content.to_mut().push_str(g.symbol);
                } else {
                    line.push_span(Span::styled(g.symbol.to_owned(), g.style));
                }
            }
            rows.push(line);
            rest = next;
            while rest.first().is_some_and(|g| g.symbol == " ") {
                rest = &rest[1..];
            }
        }
    }
    rows
}

pub(super) fn expanded_why(app: &App, area: Rect) -> (Paragraph<'static>, u16) {
    let mut block = panel(&app.theme, " why ").padding(Padding::ZERO);
    if let Some(flash) = app.flash() {
        block = block.title_bottom(Span::styled(format!(" {flash} "), app.theme.accent));
    } else {
        block = block.title_bottom(Span::styled(
            " j/k scroll   R remove   esc back ",
            app.theme.key,
        ));
    }
    let inner = block.inner(area);
    let lines = app
        .why_report()
        .map(|report| {
            why_pane_lines(
                &report,
                &app.theme,
                true,
                why_history(app, &report),
                inner.width,
            )
        })
        .unwrap_or_default();
    let rows = wrap_lines(lines, inner.width);
    let limit = rows
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    (Paragraph::new(rows).block(block), limit)
}

fn exclusion_note(app: &App) -> Option<String> {
    use crate::model::SourceId;
    let id = app.pkg_source()?;
    if id == &SourceId::pacman() {
        Some("No holds: IgnorePkg in /etc/pacman.conf risks a broken partial upgrade".into())
    } else if id == &SourceId::aur() {
        let name = app
            .scan()
            .aur_helper
            .helper()
            .map_or("no helper", |h| h.bin());
        if name == "paru" {
            let action = if app.hold_candidate().is_some() {
                "Space: toggle session hold"
            } else {
                "No hold: repo match or unverified"
            };
            Some(format!(
                "{action} | split package siblings unknown\nHeld packages can break as libraries change. paru may ask for dependencies."
            ))
        } else {
            Some(format!(
                "{name}: holds unavailable. paclens has not verified this helper."
            ))
        }
    } else if id == &SourceId::flatpak() {
        Some("No holds: masks persist and a scanned ref list can miss updates".into())
    } else {
        None
    }
}

fn draw_packages(frame: &mut Frame, area: Rect, app: &App) {
    if let Some(top) = app.why_scroll {
        let (body, limit) = expanded_why(app, area);
        frame.render_widget(body.scroll((top.min(limit), 0)), area);
        return;
    }
    let theme = &app.theme;
    let source = app.pkg_source().map(|s| s.to_string()).unwrap_or_default();
    let title = format!(" paclens · {source} · {} packages ", app.pkg_total());
    let inner = screen_body(frame, area, theme, title);
    let show_filter = app.is_filter_active() || !app.pkg_filter().is_empty();
    let note = exclusion_note(app);
    let aur = app.pkg_source() == Some(&crate::model::SourceId::aur());
    let note_rows = if aur {
        note.as_ref().map_or(0, |n| n.lines().count() as u16) + u16::from(show_filter)
    } else {
        1
    };
    let chunks = Layout::vertical([
        Constraint::Length(1),         // source summary
        Constraint::Min(3),            // table (+ optional why pane)
        Constraint::Length(note_rows), // filter and package hold guidance
        Constraint::Length(1),         // footer
    ])
    .split(inner);

    let (explicit, deps, runtimes, bytes) = app.pkg_summary();
    let mut summary = vec![
        Span::styled(explicit.to_string(), theme.accent),
        Span::styled(" explicit ", theme.primary),
        Span::styled(format!("{b} ", b = theme.glyphs.bullet), theme.dim),
        Span::styled(deps.to_string(), theme.accent),
        Span::styled(" dependencies ", theme.primary),
    ];
    if runtimes > 0 {
        summary.extend([
            Span::styled(format!("{b} ", b = theme.glyphs.bullet), theme.dim),
            Span::styled(runtimes.to_string(), theme.accent),
            Span::styled(" runtimes ", theme.primary),
        ]);
    }
    if bytes > 0 {
        summary.extend([
            Span::styled(format!("{b} ", b = theme.glyphs.bullet), theme.dim),
            Span::styled(crate::format::human_bytes(bytes), theme.primary),
            Span::styled(" total", theme.dim),
        ]);
    }
    summary.extend([
        Span::styled(format!(" {b} ", b = theme.glyphs.bullet), theme.dim),
        Span::styled(format!("sort: {}", app.pkg_sort().label()), theme.dim),
    ]);
    frame.render_widget(Paragraph::new(Line::from(summary)), chunks[0]);

    // The pane is permanent: it carries the description in full, which no
    // column ever could. A landscape terminal puts it beside the table; too
    // narrow for that and the split turns vertical, because a side pane there
    // would leave neither half readable.
    let rows = app.pkg_rows();
    let cursor = app.pkg_row_index(&rows);
    let selected = match rows.get(cursor) {
        Some(PkgRow::Pkg(p)) => Some(*p),
        _ => None,
    };
    if chunks[1].width >= SIDE_PANE_MIN_WIDTH {
        let geo = pkg_geometry(
            app,
            &rows,
            chunks[1].width.saturating_sub(4),
            true,
            app.pane_bias(),
        );
        let panes = Layout::horizontal([Constraint::Length(geo.table_w + 2), Constraint::Min(20)])
            .split(chunks[1]);
        render_package_table(frame, panes[0], app, &geo, &rows, cursor);
        render_why_pane(frame, panes[1], app, selected);
    } else {
        let stack = Layout::vertical([Constraint::Min(3), Constraint::Length(7)]).split(chunks[1]);
        let geo = pkg_geometry(app, &rows, stack[0].width.saturating_sub(2), false, 0);
        render_package_table(frame, stack[0], app, &geo, &rows, cursor);
        render_why_pane(frame, stack[1], app, selected);
    }

    if show_filter {
        render_filter_line(
            frame,
            chunks[2],
            app,
            rows.iter().filter(|r| matches!(r, PkgRow::Pkg(_))).count(),
        );
    }
    if let Some(note) = note
        && (aur || !show_filter)
    {
        let mut slot = chunks[2];
        if show_filter {
            slot.y += 1;
            slot.height = slot.height.saturating_sub(1);
        }
        frame.render_widget(Paragraph::new(note).style(theme.accent), slot);
    }

    let g = theme.glyphs;
    let updown = format!("{}{}", g.up, g.down);
    let line = if app.preview_scroll.is_some() {
        keys_line(
            theme,
            &[(&updown, "scroll"), ("enter", "expand"), ("esc", "list")],
        )
    } else if app.is_filter_active() {
        keys_line(
            theme,
            &[("type", "to filter"), ("enter", "apply"), ("esc", "cancel")],
        )
    } else if let Some(flash) = app.flash() {
        // The keys come back with the next press, which clears the flash.
        Line::styled(flash.to_string(), theme.accent)
    } else {
        let hints = [
            (updown.as_str(), "move"),
            ("enter", "why"),
            ("/", "filter"),
            ("s", "sort"),
            ("[ ]", "pane"),
            ("esc", "back"),
            ("q", "quit"),
        ];
        let rows = wrap_hints(&hints, usize::from(chunks[3].width.saturating_sub(1)));
        keys_line(theme, rows.first().map(Vec::as_slice).unwrap_or_default())
    };
    frame.render_widget(Paragraph::new(line), bottom_line(chunks[3]));
}

/// VERSION + TYPE + SIZE (+ KIND) plus the spacing between every column.
fn fixed_columns_width(kind_col: bool) -> u16 {
    12 + 10 + 11 + if kind_col { 7 + 2 } else { 0 } + 2 * 4
}

/// NAME takes what its longest entry needs, up to `cap`. Group headers
/// ("pending updates (12)") live in the NAME cell, so they set the floor too —
/// a header cut in half is worse than a wide column.
fn name_column_width(rows: &[PkgRow<'_>], cap: u16) -> u16 {
    let longest = rows
        .iter()
        .map(|r| match r {
            PkgRow::Pkg(p) => p.name.chars().count(),
            PkgRow::Header(label, count) => label.chars().count() + count.to_string().len() + 5,
        })
        .max()
        .unwrap_or(20) as u16;
    longest.min(cap).max(12)
}

/// How the package screen divides a width. Computed once and handed to both
/// the split and the table, because two sides deciding it separately is what
/// leaves a dead strip between them.
struct PkgGeometry {
    /// NAME absorbs whatever the fixed columns leave, so the table always
    /// fills its side and nothing sits dead against the divider.
    name_w: u16,
    /// The pane takes whatever is left of the area.
    table_w: u16,
    /// VERSION and SIZE do not fit; the table shows name and reason only.
    narrow: bool,
}

/// `available` is the whole area the table and pane share. Stacked, the table
/// takes all of it; side by side, the table takes what its columns need and
/// the pane the rest, up to the pane's cap.
fn pkg_geometry(
    app: &App,
    rows: &[PkgRow<'_>],
    available: u16,
    pane: bool,
    bias: i16,
) -> PkgGeometry {
    let kind_col = app.pkg_source_is_flatpak();
    let fixed = fixed_columns_width(kind_col) + app.theme.glyphs.pointer.chars().count() as u16;
    let narrow = fixed + 12 > if pane { available / 3 * 2 } else { available };
    if narrow {
        let table_w = if pane { available / 2 } else { available };
        return PkgGeometry {
            name_w: table_w.saturating_sub(12).max(12),
            table_w,
            narrow,
        };
    }

    let name_w = name_column_width(rows, available.saturating_sub(fixed));
    let table_w = if pane {
        // The pane's share of what the columns leave, then the reader's own
        // nudge on top of it.
        let leftover = available.saturating_sub(fixed + name_w);
        let pane_w = (i32::from(leftover.min(PANE_MAX_WIDTH)) + i32::from(bias))
            .clamp(24, i32::from(available) / 3 * 2) as u16;
        available.saturating_sub(pane_w)
    } else {
        available
    };
    PkgGeometry {
        name_w: table_w.saturating_sub(fixed).max(12),
        table_w,
        narrow,
    }
}

/// A narrow table carries NAME and VERSION only. TYPE and SIZE (and KIND) go
/// because at that width they truncate into noise, and because a squeezed
/// list is still answering "what do I have" — which the pane, always open,
/// answers at length for the row under the cursor (#57).
fn render_package_table(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    geo: &PkgGeometry,
    rows: &[PkgRow<'_>],
    cursor: usize,
) {
    let theme = &app.theme;
    let block =
        focus_pane(theme, " packages ", app.preview_scroll.is_none()).padding(Padding::ZERO);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let area = inner;
    let narrow = geo.narrow;
    // KIND only says something for Flatpak (app vs runtime); everywhere else
    // it is a column of em dashes (#55).
    let kind_col = !narrow && app.pkg_source_is_flatpak();
    let name_w = geo.name_w;

    if rows.is_empty() {
        let msg = if app.pkg_filter().is_empty() {
            "no packages"
        } else {
            "no matches - esc clears the filter"
        };
        frame.render_widget(
            Paragraph::new(msg)
                .style(theme.dim)
                .alignment(Alignment::Center),
            area,
        );
        return;
    }

    let header = if narrow {
        Row::new(vec![Cell::from("Name"), Cell::from("Version")])
    } else {
        let mut cells = vec![Cell::from("Name"), Cell::from("Version")];
        if kind_col {
            cells.push(Cell::from("KIND"));
        }
        cells.extend([
            Cell::from(if kind_col { "Where" } else { "Type" }),
            Cell::from(Line::from("Size").alignment(Alignment::Right)),
        ]);
        Row::new(cells)
    }
    .style(theme.dim);

    // A pending update reads accented whatever the sort — it is the same
    // fact about the package either way. Under a filter the accent would
    // compete with the match highlighting.
    let accent_pending = app.pkg_filter().is_empty();
    let largest = rows.iter().filter_map(|row| match row {
        PkgRow::Pkg(p) => p.size_bytes,
        PkgRow::Header(..) => None,
    });
    let largest = largest.max().unwrap_or(0);
    // Width and size scale describe the full list. Only format cells for
    // the viewport, including any group headers that scroll into it.
    let height = usize::from(area.height.saturating_sub(1));
    let offset = app
        .pkg_offset()
        .min(cursor)
        .max((cursor + 1).saturating_sub(height));
    let visible = &rows[offset..rows.len().min(offset + height)];
    let body: Vec<Row> = visible
        .iter()
        .map(|row| {
            let p = match row {
                PkgRow::Header(..) => {
                    // Painted over afterwards, full width: a table row cannot
                    // span columns, and a group header that stops at the NAME
                    // column reads as another row.
                    let mut cells = vec![Cell::from("")];
                    let width = if narrow { 2 } else { 3 + usize::from(kind_col) };
                    cells.resize_with(width, || Cell::from(""));
                    return Row::new(cells);
                }
                PkgRow::Pkg(p) => p,
            };
            let name = if p.source_id == crate::model::SourceId::aur()
                && app.aur_holds.contains(&p.name)
            {
                Span::styled(format!("[held] {}", p.name), theme.accent)
            } else if accent_pending && app.pkg_pending(&p.name) {
                Span::styled(p.name.clone(), theme.accent)
            } else {
                Span::styled(p.name.clone(), theme.primary)
            };
            // Flatpak records no install reason, so TYPE would be a column
            // of em dashes; it carries the installation instead — the thing
            // that used to be a source of its own (design §13).
            let reason = match (p.scope, p.install_reason) {
                (Some(scope), _) => Span::styled(
                    p.installation.as_deref().unwrap_or(scope.label()),
                    theme.primary,
                ),
                (None, crate::model::InstallReason::Explicit) => {
                    Span::styled("explicit", theme.primary)
                }
                (None, crate::model::InstallReason::Dependency) => {
                    Span::styled("dependency", theme.dim)
                }
                (None, crate::model::InstallReason::Unknown) => {
                    Span::styled(theme.glyphs.dash, theme.dim)
                }
            };
            if narrow {
                // Version over reason: at this width the question is what you
                // have, not how it got here (#57).
                return Row::new(vec![
                    Cell::from(name),
                    Cell::from(Span::styled(p.version.clone(), theme.dim)),
                ]);
            }
            let size = match p.size_bytes {
                Some(b) => Span::styled(crate::format::human_bytes(b), theme.primary),
                None => Span::styled(theme.glyphs.dash, theme.dim),
            };
            // Draw only in unused NAME padding. A long name always wins.
            let mut name = Line::from(name);
            if theme.colored()
                && let Some(bytes) = p.size_bytes
                && largest > 0
                && name.width() + 8 <= usize::from(name_w)
            {
                name.push_span(Span::raw(
                    " ".repeat(usize::from(name_w) - name.width() - 6),
                ));
                name.spans
                    .extend(ratio_bar(theme.primary, theme.border, bytes, largest, 6));
            }
            let mut cells = vec![
                Cell::from(name),
                Cell::from(Span::styled(p.version.clone(), theme.dim)),
            ];
            if kind_col {
                let kind = if p.runtime {
                    Span::styled("runtime", theme.dim)
                } else {
                    Span::styled("app", theme.primary)
                };
                cells.push(Cell::from(kind));
            }
            cells.extend([
                Cell::from(reason),
                Cell::from(Line::from(size).alignment(Alignment::Right)),
            ]);
            Row::new(cells)
        })
        .collect();

    let widths: Vec<Constraint> = if narrow {
        vec![Constraint::Min(20), Constraint::Length(12)]
    } else {
        let mut w = vec![Constraint::Length(name_w), Constraint::Length(12)];
        if kind_col {
            w.push(Constraint::Length(7));
        }
        w.extend([Constraint::Length(10), Constraint::Length(11)]);
        w
    };
    let table = Table::new(body, widths)
        .header(header)
        .column_spacing(2)
        .row_highlight_style(theme.selected)
        .highlight_symbol(theme.glyphs.pointer);

    let mut state = TableState::default().with_selected(cursor.checked_sub(offset));
    frame.render_stateful_widget(table, area, &mut state);

    for (i, row) in visible.iter().enumerate() {
        let y = area.y + 1 + i as u16;
        if y >= area.y + area.height {
            break;
        }
        let PkgRow::Header(label, count) = row else {
            continue;
        };
        // Only the pending group carries the update colour.
        let style = if *label == "pending updates" {
            theme.accent.add_modifier(Modifier::BOLD | Modifier::DIM)
        } else {
            theme.header
        };
        let titled = label
            .split(' ')
            .map(|word| {
                let mut c = word.chars();
                match c.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), c.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let body = format!("{titled} ({count})");
        let line = Line::styled(format!("  {body}"), style);
        frame.render_widget(
            Paragraph::new(line),
            Rect {
                x: area.x,
                y,
                width: area.width,
                height: 1,
            },
        );
    }
}

fn render_filter_line(frame: &mut Frame, area: Rect, app: &App, shown: usize) {
    let theme = &app.theme;
    let cursor = if app.is_filter_active() {
        theme.glyphs.cursor
    } else {
        ""
    };
    let mut spans = vec![
        Span::styled("/", theme.accent),
        Span::styled(format!("{}{cursor}", app.pkg_filter()), theme.primary),
        Span::styled(format!("   {shown} of {}", app.pkg_total()), theme.dim),
    ];
    // A row that matched on its description looks like a row that matched on
    // nothing, so say what the query actually hit (#58).
    let fields = app.filter_fields();
    if fields.len() > 1
        || fields
            .first()
            .is_some_and(|&(f, _)| f != PkgMatchField::Name)
    {
        let by = fields
            .iter()
            .map(|(f, n)| format!("{n} by {}", f.label()))
            .collect::<Vec<_>>()
            .join(", ");
        spans.push(Span::styled(
            format!("   {b} {by}", b = theme.glyphs.bullet),
            theme.dim,
        ));
    }
    let line = Line::from(spans);
    frame.render_widget(Paragraph::new(line), area);
}

/// The why side pane: the analyzer's report for the row under the cursor,
/// live — same data the CLI prints (P5).
/// The package screen's side pane: what the row is, then why it is here.
fn render_why_pane(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    selected: Option<&crate::model::Package>,
) {
    let theme = &app.theme;
    let block = focus_pane(theme, " why ", app.preview_scroll.is_some());
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(p) = selected else {
        frame.render_widget(Paragraph::new("no selection").style(theme.dim), inner);
        return;
    };
    // The description leads: it is the one thing the table can no longer show.
    let mut lines = Vec::new();
    let report = app.why_for(p);
    lines.push(Line::from(vec![
        Span::styled(p.name.clone(), theme.accent),
        Span::styled(format!("  {}", p.version), theme.dim),
    ]));
    if let crate::analyzer::WhyReport::Found(d) = &report
        && !d.downgrades.is_empty()
    {
        lines.push(Line::styled(
            format!(
                "{} older in cache at scan time - enter for details",
                d.downgrades.len()
            ),
            theme.accent,
        ));
    }
    lines.push(Line::from(Span::styled(
        p.description
            .clone()
            .unwrap_or("no description".to_string()),
        theme.primary,
    )));
    if let Some(scope) = p.scope {
        lines.push(Line::from(vec![
            Span::styled(format!("{:10}", "where"), theme.dim),
            Span::styled(
                format!(
                    "{} installation",
                    p.installation.as_deref().unwrap_or(scope.label())
                ),
                theme.primary,
            ),
        ]));
    }
    lines.push(Line::default());
    lines.extend(why_pane_lines(
        &report,
        theme,
        false,
        why_history(app, &report),
        inner.width,
    ));
    render_report(
        frame,
        area,
        inner,
        theme,
        lines,
        app.preview_scroll.unwrap_or_default(),
    );
}

fn render_report(
    frame: &mut Frame,
    area: Rect,
    inner: Rect,
    t: &Theme,
    lines: Vec<Line<'static>>,
    scroll: u16,
) {
    let lines = wrap_lines(lines, inner.width);
    let top = usize::from(scroll).min(lines.len().saturating_sub(inner.height as usize));
    more_below(
        frame,
        area,
        t,
        lines.len().saturating_sub(top + inner.height as usize),
    );
    frame.render_widget(Paragraph::new(lines).scroll((top as u16, 0)), inner);
}

/// `title` prints the `why · <name>` heading. The package screen's pane names
/// the package itself a line above, so it asks for the report without one.
fn why_pane_lines(
    report: &crate::analyzer::WhyReport,
    theme: &Theme,
    title: bool,
    history: Option<String>,
    width: u16,
) -> Vec<Line<'static>> {
    use crate::analyzer::{Verdict, WhyReport};
    use crate::model::InstallReason;

    let kv = |label: &str, value: String, style| {
        Line::from(vec![
            Span::styled(format!("{:10}", label), theme.dim),
            Span::styled(theme.glyphs.prose(value), style),
        ])
    };
    let names = |list: &[String]| {
        let mut text = list.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
        if list.is_empty() {
            text = "nothing".to_string();
        } else if list.len() > 6 {
            text.push_str(&format!(
                " {} {} more",
                theme.glyphs.ellipsis,
                list.len() - 6
            ));
        }
        text
    };

    match report {
        WhyReport::Found(p) => {
            let mut lines = if title {
                vec![
                    Line::from(Span::styled(
                        format!("why {} {}", theme.glyphs.bullet, p.package),
                        theme.title,
                    )),
                    Line::default(),
                ]
            } else {
                Vec::new()
            };
            let reason = if p.source_id == crate::model::SourceId::flatpak() {
                if p.runtime {
                    "flatpak runtime".to_string()
                } else {
                    "flatpak app · self-contained".to_string()
                }
            } else if p.caps.install_reason {
                match p.reason {
                    InstallReason::Explicit => "explicit".to_string(),
                    InstallReason::Dependency => match p.depth_from_explicit {
                        Some(d) => format!("dependency · {d} hop{}", plural(d)),
                        None => "dependency".to_string(),
                    },
                    InstallReason::Unknown => "unknown".to_string(),
                }
            } else {
                "install reason not recorded".to_string()
            };
            lines.push(kv("reason", reason, theme.primary));
            if p.confidence == crate::model::Confidence::Unknown || p.verdict == Verdict::Unclear {
                lines.push(kv(
                    "needed by",
                    "reverse dependencies unavailable".into(),
                    theme.dim,
                ));
            } else {
                // "needed by" doubles as the breakage list — removing this
                // package breaks exactly what requires it.
                lines.push(kv("needed by", names(&p.required_by), theme.primary));
                lines.push(kv(
                    if p.source_id == crate::model::SourceId::flatpak() {
                        "unused"
                    } else {
                        "orphans"
                    },
                    names(&p.would_remove),
                    theme.primary,
                ));
                if !p.tree.is_empty() {
                    lines.push(Line::default());
                    lines.push(Line::from(Span::styled("chain".to_string(), theme.dim)));
                    let g = theme.glyphs;
                    const TREE_ROWS: usize = 10;
                    let rows = crate::analyzer::tree_lines(
                        &p.tree,
                        (g.tree_branch, g.tree_last, g.tree_pipe, g.tree_blank),
                    );
                    let total = rows.len();
                    // Only a link weaker than confirmed is marked: the verdict
                    // carries the weakest label, so unmarked means confirmed.
                    for row in rows.into_iter().take(TREE_ROWS) {
                        let mut spans = vec![Span::styled(row.prefix, theme.dim)];
                        match row.confidence {
                            Some(c) => {
                                spans.push(Span::styled(row.name, theme.primary));
                                if c != crate::model::Confidence::Confirmed {
                                    spans.push(Span::styled(" [", theme.dim));
                                    spans.push(confidence_span(c, theme));
                                    spans.push(Span::styled("]", theme.dim));
                                }
                            }
                            None => spans.push(Span::styled(row.name, theme.dim)),
                        }
                        lines.push(Line::from(spans));
                    }
                    if total > TREE_ROWS {
                        lines.push(Line::from(Span::styled(
                            format!("{} {} more rows", theme.glyphs.ellipsis, total - TREE_ROWS),
                            theme.dim,
                        )));
                    }
                }
            }
            lines.push(Line::default());
            let verdict_style = match p.verdict {
                Verdict::LikelySafe => theme.success,
                Verdict::IsADependency => theme.accent,
                Verdict::Unclear => theme.error,
            };
            lines.push(Line::from(vec![
                Span::styled(
                    if p.downgrades.is_empty() {
                        p.verdict.to_string()
                    } else {
                        format!("removal: {}", p.verdict)
                    },
                    verdict_style,
                ),
                Span::styled("  [", theme.dim),
                confidence_span(p.confidence, theme),
                Span::styled("]", theme.dim),
            ]));
            lines.push(Line::default());
            // When the package arrived and how often it has moved (#8). Absent
            // for anything the log tail predates, and for Flatpak, which keeps
            // no equivalent log.
            if p.caps.dependency_graph
                && let Some(history) = history
            {
                lines.push(kv("history", history, theme.dim));
            }
            for caveat in &p.caveats {
                lines.push(Line::from(vec![
                    Span::styled(format!("{:10}", "caveat"), theme.dim),
                    Span::styled(caveat.clone(), theme.accent),
                ]));
            }
            if let Some(link) = &p.comments {
                lines.push(kv("comments", link.clone(), theme.dim));
            }
            if !p.downgrades.is_empty() {
                lines.push(Line::styled("Downgrade commands (text only)", theme.title));
            }
            for archive in &p.downgrades {
                lines.push(Line::styled(archive.evidence(), theme.accent));
                // Archive names and tool names are ASCII by construction.
                // Comment out incomplete previews so a paste cannot run them.
                let width = usize::from(width);
                if archive.command.len() <= width {
                    lines.push(Line::styled(archive.command.clone(), theme.primary));
                } else {
                    let suffix = "... [truncated]";
                    let prefix_len = width.saturating_sub(2 + suffix.len());
                    let preview = if prefix_len == 0 {
                        "# [cut]".into()
                    } else {
                        format!(
                            "# {}{suffix}",
                            archive.command.chars().take(prefix_len).collect::<String>()
                        )
                    };
                    lines.push(Line::styled(preview, theme.accent));
                    let hint = format!("full command: paclens why {}", p.package);
                    let generic = "full command: paclens why <pkg>";
                    let hint = if hint.len() <= width {
                        hint
                    } else if width >= generic.len() {
                        generic.into()
                    } else {
                        "enter: expand why".into()
                    };
                    lines.push(Line::styled(hint, theme.dim));
                }
            }
            if !p.commands.is_empty() {
                lines.push(kv("commands", p.commands.join(", "), theme.primary));
            }
            for line in &p.copies {
                lines.push(kv("duplicate", line.clone(), theme.accent));
            }
            lines
        }
        WhyReport::NotFound { .. } => {
            vec![Line::from(Span::styled("no data for this row", theme.dim))]
        }
    }
}

/// The history line for whatever the report is about, or `None` when the
/// report found nothing to ask about.
fn why_history(app: &App, report: &crate::analyzer::WhyReport) -> Option<String> {
    match report {
        crate::analyzer::WhyReport::Found(p) if p.caps.dependency_graph => {
            app.package_history(&p.package)
        }
        _ => None,
    }
}

fn plural(n: u32) -> &'static str {
    if n == 1 { "" } else { "s" }
}

// ---------------------------------------------------------------------------
// Confirm modal
// ---------------------------------------------------------------------------

/// Center a `width` × `height` box inside `area`, clamped to fit.
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

// ---------------------------------------------------------------------------
// Startup splash
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Shared
// ---------------------------------------------------------------------------

/// A single document or dialog owns the focus.
fn panel(theme: &Theme, title: &'static str) -> Block<'static> {
    focus_pane(theme, theme.glyphs.prose(title.to_owned()), true)
}

fn screen_body(frame: &mut Frame, area: Rect, theme: &Theme, title: String) -> Rect {
    let [header, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
    frame.render_widget(Span::styled(theme.glyphs.prose(title), theme.title), header);
    body
}

fn render_too_small(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let mut text = vec![
        Line::from("terminal too small"),
        Line::from("40 x 10 minimum"),
    ];
    if app.auto() {
        text.push(Line::from("full auto on"));
    }
    frame.render_widget(
        Paragraph::new(text)
            .style(theme.dim)
            .alignment(Alignment::Center),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CacheSizes, InstallReason, Package, PendingUpdate, SCHEMA_VERSION, ScanResult, Source,
        SourceId, SourceKind,
    };
    use crate::tui::app::{AppOptions, ExecKind};
    use crate::tui::theme::Theme;
    use chrono::Utc;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    fn pkg(name: &str, source: SourceId) -> Package {
        Package {
            installation: None,
            flatpak_ref: None,
            repo_version: None,
            scope: None,
            name: name.to_string(),
            version: "1".to_string(),
            source_id: source,
            install_reason: InstallReason::Unknown,
            size_bytes: None,
            description: None,
            depends_on: Vec::new(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: Vec::new(),
            runtime: false,
            foreign: false,
            signed: true,
            packager: None,
        }
    }

    fn upd(name: &str, cur: &str, new: &str, source: SourceId) -> PendingUpdate {
        PendingUpdate {
            package_name: name.to_string(),
            current_version: cur.to_string(),
            available_version: new.to_string(),
            source_id: source,
            size: Default::default(),
        }
    }

    fn scan_with(updates: Vec<PendingUpdate>) -> ScanResult {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: vec![
                Source {
                    id: SourceId::pacman(),
                    kind: SourceKind::Pacman,
                    available: true,
                    last_scanned: Some(Utc::now()),
                    accurate_updates: true,
                    scan_error: None,
                },
                Source {
                    id: SourceId::flatpak(),
                    kind: SourceKind::Flatpak,
                    available: true,
                    last_scanned: Some(Utc::now()),
                    accurate_updates: true,
                    scan_error: None,
                },
                // A configured source that cannot run: no helper on PATH.
                Source {
                    id: SourceId::aur(),
                    kind: SourceKind::Aur,
                    available: false,
                    last_scanned: None,
                    accurate_updates: true,
                    scan_error: None,
                },
            ],
            packages: vec![pkg("a", SourceId::pacman())],
            updates,
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: CacheSizes {
                paccache: "paccache -rk3".into(),
                ..CacheSizes::default()
            },
            flatpak_profile_sizes: Default::default(),
            profile_dir_sizes: Default::default(),
            aur_helper: crate::providers::aur::HelperChoice::Detected(
                crate::providers::aur::AurHelper::Paru,
            ),
            kernel: None,
            pacfiles: Vec::new(),
            stale_processes: Vec::new(),
            repo_arch: Default::default(),
            news: Vec::new(),
            mirror: None,
            overlap_failures: Default::default(),
            build_deps: Default::default(),
            check_ms: Default::default(),
            shadows: Vec::new(),
        }
    }

    fn flatten(buf: &Buffer) -> String {
        let area = buf.area;
        let mut out = String::new();
        for y in 0..area.height {
            for x in 0..area.width {
                if let Some(cell) = buf.cell((x, y)) {
                    out.push_str(cell.symbol());
                }
            }
            out.push('\n');
        }
        out
    }

    fn render(app: &App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let _ = draw(frame, app);
            })
            .unwrap();
        flatten(terminal.backend().buffer())
    }

    #[test]
    fn the_selected_source_runs_into_its_updates_with_their_sizes() {
        let mut known = upd("firefox", "1.0", "2.0", SourceId::pacman());
        known.size = crate::model::UpdateSize {
            download: Some(80 << 20),
            net: Some(-(3 << 20)),
        };
        let unsaid = upd("bash", "1.0", "2.0", SourceId::pacman());
        let other = upd("a.b.C", "1", "2", SourceId::flatpak());
        let mut app = App::new(
            scan_with(vec![known, unsaid, other]),
            Theme::dark(),
            AppOptions::test(),
        );
        let screen = render(&app, 140, 40);
        let line = |what: &str| {
            screen
                .lines()
                .find(|l| l.contains(what))
                .map(str::to_owned)
                .unwrap_or_default()
        };
        assert!(line(" Sources ").contains(" Updates "), "{screen}");
        assert!(!screen.contains("Pending"), "{screen}");
        assert!(line("Download").contains("Net change"), "{screen}");
        assert!(line("firefox").contains("80.00 MiB     -3.00 MiB"));
        assert!(!line("bash").contains("MiB"), "unknown is blank");
        assert!(line("] pacman").contains("━▶"), "{screen}");
        assert_eq!(screen.matches("━▶").count(), 1);

        // No reported sizes, no size columns.
        app.on_next();
        let next = render(&app, 140, 40);
        assert!(!next.contains("Download") && !next.contains("Net change"));
        let row = next.lines().find(|l| l.contains("━▶")).unwrap_or_default();
        assert!(!row.contains("] pacman"), "the link follows the cursor");
    }

    #[test]
    fn a_lone_updates_pane_names_its_source() {
        let ups = vec![upd("firefox", "1.0", "2.0", SourceId::pacman())];
        let mut app = App::new(scan_with(ups), Theme::dark(), AppOptions::test());
        app.focus_right();
        let screen = render(&app, 70, 20);
        assert!(screen.contains(" pacman updates "), "{screen}");
        assert!(!screen.contains("━▶"), "nothing to link to");
    }

    #[test]
    fn theme_preview_paints_the_whole_screen_and_cannot_confirm_a_plan() {
        let theme = Theme::resolve(crate::config::ColorTheme::Named("everforest"), false);
        let mut app = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            theme,
            AppOptions::test(),
        );
        app.armed = Some(app.update_plan());
        app.picker = Some(crate::tui::theme::Picker::open(
            &app.theme,
            true,
            app.theme.choice,
        ));
        for (w, h) in [(40, 10), (80, 24), (150, 40)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let result = term
                .draw(|frame| assert!(draw(frame, &app).is_none()))
                .unwrap();
            let buf = result.buffer;
            assert!(
                buf.content
                    .iter()
                    .all(|cell| Some(cell.bg) == app.theme.primary.bg
                        || Some(cell.bg) == app.theme.selected.bg)
            );
            assert!(flatten(buf).contains("everforest"));
        }
    }

    #[test]
    fn no_rows_has_one_empty_message_and_no_update_hint() {
        let mut scan = scan_with(vec![]);
        scan.packages.clear();
        let app = App::new(scan, Theme::none(), AppOptions::test());
        let text = render(&app, 80, 24);
        assert!(
            text.contains("No package sources to show.")
                && text.contains("r refresh")
                && !text.contains("u update"),
            "{text}"
        );
    }

    #[test]
    fn source_table_is_visible_and_toggle_updates_scope() {
        let mut app = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            Theme::none(),
            AppOptions::test(),
        );
        let home = render(&app, 80, 24);
        assert!(
            home.contains("Status") && home.contains("1 update") && home.contains("[x] pacman"),
            "{home}"
        );
        app.toggle_selected();
        assert!(source_row(&render(&app, 80, 24), "pacman").contains("[ ] pacman"));
    }

    #[test]
    fn arrows_cycle_both_ways_without_losing_the_source() {
        let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
        app.on_next();
        let selected = app.selected();
        for (right, panes) in [
            (
                true,
                [DashPane::Updates, DashPane::Attention, DashPane::Sources],
            ),
            (
                false,
                [DashPane::Attention, DashPane::Updates, DashPane::Sources],
            ),
        ] {
            for pane in panes {
                if right {
                    app.focus_right()
                } else {
                    app.focus_left()
                }
                assert_eq!(app.dash_focus(), pane);
                assert_eq!(app.selected(), selected);
                let page = render(&app, 60, 20);
                assert!(
                    page.contains(match pane {
                        DashPane::Sources => "[Sources]",
                        DashPane::Updates => "[pacman",
                        DashPane::Attention => "[Attention]",
                    }),
                    "{page}"
                );
            }
        }
    }

    #[test]
    fn package_arrows_focus_preview_without_arming_removal() {
        let mut app = pkg_app();
        app.focus_right();
        assert!(render(&app, 80, 24).contains("[why]"));
        assert!(app.why_scroll.is_none());
        app.focus_left();
        assert!(render(&app, 80, 24).contains("[packages]"));
    }

    #[test]
    fn dashboard_renders_with_an_update_hint() {
        let app = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            Theme::none(),
            AppOptions::test(),
        );
        let text = render(&app, 70, 14);
        assert!(text.contains("paclens"));
        assert!(text.contains("Inst."));
        assert!(text.contains("u update"), "footer hint missing:\n{text}");
        assert!(text.contains("enter open"), "footer hint missing:\n{text}");
    }

    // --- key-hint wrapping ---

    /// Columns a wrapped row actually occupies once `keys_line` draws it.
    fn row_width(row: &[KeyHint<'_>]) -> usize {
        row.iter().map(|&h| hint_width(h)).sum::<usize>() + HINT_SEP * row.len().saturating_sub(1)
    }

    fn ranked() -> [(u8, KeyHint<'static>); 9] {
        dashboard_hints("^v<>")
    }

    #[test]
    fn wrapped_rows_never_exceed_the_width() {
        let r = ranked();
        let hints: Vec<KeyHint<'_>> = r.iter().map(|&(_, h)| h).collect();
        for width in 10..=120 {
            for row in wrap_hints(&hints, width) {
                assert!(
                    row_width(&row) <= width,
                    "row {row:?} is {} wide at width {width}",
                    row_width(&row)
                );
            }
        }
    }

    #[test]
    fn fit_hints_respects_max_rows_at_every_width() {
        let r = ranked();
        for width in 6..=140 {
            for max_rows in 1..=4 {
                let rows = fit_hints(&r, width, max_rows);
                assert!(
                    rows.len() <= max_rows,
                    "{} rows at width {width}, max {max_rows}",
                    rows.len()
                );
                for row in &rows {
                    assert!(row_width(row) <= width, "clipped at width {width}: {row:?}");
                }
            }
        }
    }

    #[test]
    fn the_update_key_survives_every_width_that_can_show_anything() {
        let r = ranked();
        for width in 12..=140 {
            let rows = fit_hints(&r, width, 1);
            let shown: Vec<&str> = rows.iter().flatten().map(|&(k, _)| k).collect();
            assert!(
                shown.contains(&"u"),
                "the update key dropped at width {width}: {shown:?}"
            );
        }
    }

    #[test]
    fn the_theme_hint_drops_before_quit_and_update() {
        let r = ranked();
        // One narrow row: only the highest-priority hints can survive.
        let rows = fit_hints(&r, 26, 1);
        let shown: Vec<&str> = rows.iter().flatten().map(|&(k, _)| k).collect();
        assert!(
            !shown.contains(&"T"),
            "theme should have dropped: {shown:?}"
        );
        assert!(shown.contains(&"u"), "{shown:?}");
    }

    #[test]
    fn a_wide_pane_shows_every_hint() {
        let r = ranked();
        let rows = fit_hints(&r, 64, 3);
        let shown: Vec<&str> = rows.iter().flatten().map(|&(k, _)| k).collect();
        assert_eq!(shown.len(), r.len(), "not all hints shown: {shown:?}");
    }

    #[test]
    fn hints_keep_their_display_order_as_they_drop() {
        let r = ranked();
        let order: Vec<&str> = r.iter().map(|&(_, (k, _))| k).collect();
        for width in 12..=120 {
            let rows = fit_hints(&r, width, 3);
            let shown: Vec<&str> = rows.iter().flatten().map(|&(k, _)| k).collect();
            let mut expected = order.clone();
            expected.retain(|k| shown.contains(k));
            assert_eq!(shown, expected, "order scrambled at width {width}");
        }
    }

    #[test]
    fn dashboard_key_rows_fit_the_width_they_are_given() {
        // Both glyph sets: the unicode arrows and their ASCII fallbacks are
        // the same column count, so neither may overflow where the other fits.
        for theme in [Theme::none(), Theme::dark()] {
            for width in 8..=140 {
                for max_rows in 1..=3 {
                    let rows = dashboard_key_rows(&theme, width, max_rows);
                    assert!(rows.len() <= max_rows, "too many rows at {width}");
                    for line in &rows {
                        assert!(
                            line.width() <= width,
                            "line {} wide at width {width}: {line:?}",
                            line.width()
                        );
                    }
                }
            }
        }
    }

    // --- dashboard ---
    #[test]
    fn dashboard_shows_scope_changes_findings_and_keys() {
        let app = App::new(
            scan_with(vec![
                upd("linux", "6.9.1", "6.9.2", SourceId::pacman()),
                upd("firefox", "127.0", "127.0.1", SourceId::pacman()),
            ]),
            Theme::none(),
            AppOptions::test(),
        );
        let text = render(&app, 96, 24);
        for pane in ["Sources", "1-2 of 2", "Attention", "? keys"] {
            assert!(text.contains(pane), "pane {pane} missing:\n{text}");
        }
        // A healthy machine: no column of zeros, one line saying so.
        assert!(text.contains("| nothing "), "{text}");
        assert!(!text.contains("orphans"), "{text}");
        // Grouped preview with version transitions.
        assert!(text.contains("6.9.1 -> 6.9.2"), "preview missing:\n{text}");
        assert!(text.contains("q quit"), "keys missing:\n{text}");
    }

    #[test]
    fn question_mark_lists_every_key_the_footer_dropped() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.toggle_help();
        let text = render(&app, 76, 24);
        assert!(!text.contains("↑"));
        for row in [
            "remove verified source",
            "h/l       switch pane",
            "show or hide details",
            "/         search and install",
            "n         next finding",
            "switch pane",
            "o         overlaps",
            "c         cleanup",
            "H         history",
            "L         update log",
            "u         commands, again to run",
        ] {
            assert!(text.contains(row), "{row} missing:\n{text}");
        }
        app.toggle_help();
        assert!(!render(&app, 96, 40).contains("any key closes"));
    }

    #[test]
    fn attention_takes_the_rows_it_needs_and_sources_the_rest() {
        let mut scan = scan_with(Vec::new());
        scan.packages.push(pkg("org.app", SourceId::flatpak()));
        scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(1_000_000);
        let app = App::new(scan, Theme::none(), AppOptions::test());
        let area = Rect::new(0, 0, 160, 49);
        let [sources, attention, updates, _] = dash_panes(area, &app, false);
        let lines = attention_lines(&app, attention.width - 4).len() as u16;
        assert_eq!(attention.height, lines + 2);
        assert_eq!(sources.height + attention.height, updates.height);
        assert!(sources.height > attention.height);
        assert_eq!(attention_limit(area, &app), 0, "nothing to scroll");
        let text = render(&app, 160, 49);
        let at = |what: &str| text.lines().position(|l| l.contains(what)).unwrap();
        assert_eq!(at("[x] pacman"), at("Inst.") + 1, "no gaps:\n{text}");
        assert_eq!(at("[x] flatpak"), at("[x] pacman") + 1, "no gaps:\n{text}");
        assert_eq!(dash_panes(area, &app, true)[1].height, 9, "seven phases");
    }

    #[test]
    fn the_big_title_needs_a_tall_window_and_colour() {
        let mut app = App::new(scan_with(Vec::new()), Theme::dark(), AppOptions::test());
        assert!(render(&app, 100, 30).contains(WORDMARK[1]));
        assert!(render(&app, 100, 29).contains("paclens   up to date"));
        assert!(render(&app, 77, 30).contains("paclens   up to date"));
        app.theme = Theme::none();
        assert!(render(&app, 100, 30).contains("paclens   up to date"));
    }

    #[test]
    fn only_an_old_scan_says_when_it_ran() {
        let mut scan = scan_with(Vec::new());
        scan.scanned_at = Utc::now() - chrono::TimeDelta::minutes(59);
        let app = App::new(scan.clone(), Theme::none(), AppOptions::test());
        assert!(!render(&app, 96, 24).contains("scanned"));
        scan.scanned_at = Utc::now() - chrono::TimeDelta::hours(3);
        let app = App::new(scan, Theme::none(), AppOptions::test());
        assert!(render(&app, 96, 24).contains("scanned"));
    }

    #[test]
    fn updates_pane_scrolls_the_full_list() {
        let ups: Vec<PendingUpdate> = (0..30)
            .map(|i| upd(&format!("pkg{i:02}"), "1", "2", SourceId::pacman()))
            .collect();
        let mut app = App::new(scan_with(ups), Theme::none(), AppOptions::test());
        let text = render(&app, 96, 24);
        assert!(
            text.contains(" Updates ") && text.contains(" of 30 "),
            "{text}"
        );
        assert!(text.contains("pkg00"), "{text}");
        assert!(!text.contains("pkg29"), "everything fit?!\n{text}");
        assert!(text.contains("1-19 of 30"), "range missing:\n{text}");

        // Focus the pane and scroll: later rows come into view.
        app.focus_updates();
        for _ in 0..30 {
            app.on_next();
        }
        let text = render(&app, 96, 24);
        assert!(!text.contains("pkg00"), "did not scroll:\n{text}");
        assert!(text.contains("pkg29"), "end not reachable:\n{text}");
        assert!(text.contains("-30 of 30"), "range did not follow:\n{text}");
    }

    #[test]
    fn updates_pane_follows_the_selected_source() {
        let mut app = App::new(
            {
                let mut scan = scan_with(vec![
                    upd("linux", "6.9.1", "6.9.2", SourceId::pacman()),
                    upd("org.x.App", "1.0", "1.1", SourceId::flatpak()),
                ]);
                scan.packages.push(pkg("foreign", SourceId::aur()));
                scan
            },
            Theme::none(),
            AppOptions::test(),
        );
        // Row 0 = pacman: only its update shows.
        let screen = render(&app, 96, 24);
        let text = &screen[screen.find(" Updates ").unwrap()..];
        assert!(text.contains("linux"), "{text}");
        assert!(!text.contains("org.x.App"), "other source leaked:\n{text}");

        // Row 1 = flatpak: swaps over.
        app.on_next();
        let screen = render(&app, 96, 24);
        let text = &screen[screen.find(" Updates ").unwrap()..];
        assert!(text.contains("org.x.App"), "{text}");
        assert!(!text.contains("linux"), "{text}");

        // Row 2 = aur: unavailable, nothing pending for it.
        app.on_next();
        let screen = render(&app, 96, 24);
        let text = &screen[screen.find(" Updates ").unwrap()..];
        assert!(
            text.contains("aur unavailable"),
            "unavailable source must be labelled:\n{text}"
        );
        assert!(!text.contains("org.x.App"), "{text}");
    }

    #[test]
    fn switching_sources_resets_the_updates_scroll() {
        let ups: Vec<PendingUpdate> = (0..30)
            .map(|i| upd(&format!("pkg{i:02}"), "1", "2", SourceId::pacman()))
            .collect();
        let mut app = App::new(scan_with(ups), Theme::none(), AppOptions::test());
        app.focus_updates();
        for _ in 0..10 {
            app.on_next();
        }
        assert_eq!(app.updates_scroll(), 10);
        app.focus_sources();
        app.on_next(); // different source selected
        assert_eq!(app.updates_scroll(), 0, "stale scroll survived");
    }

    #[test]
    fn package_list_renders_sort_headers_and_chip() {
        let mut s = scan_with(vec![upd("glibc", "2.39", "2.40", SourceId::pacman())]);
        s.packages = vec![
            rich_pkg("glibc", InstallReason::Dependency, Some(50_000_000), &[]),
            rich_pkg("bash", InstallReason::Explicit, None, &[]),
        ];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        app.cycle_sort(); // size (the default) → updates
        let text = render(&app, 140, 22);
        assert!(text.contains("sort: updates"), "chip missing:\n{text}");
        assert!(
            text.contains("Pending Updates (1)"),
            "header missing:\n{text}"
        );
        assert!(text.contains("Up To Date (1)"), "{text}");
        assert!(text.contains("s sort"), "footer missing:\n{text}");

        app.cycle_sort(); // reason
        let text = render(&app, 140, 22);
        assert!(text.contains("sort: reason"), "{text}");
        assert!(text.contains("Explicit (1)"), "{text}");
        assert!(text.contains("Dependencies (1)"), "{text}");
    }

    #[test]
    fn package_list_scrolls_with_a_margin_not_pinned_to_the_bottom() {
        let mut s = scan_with(Vec::new());
        s.packages = (0..60)
            .map(|i| rich_pkg(&format!("pkg{i:02}"), InstallReason::Explicit, None, &[]))
            .collect();
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        app.set_pkg_viewport(pkg_body_rows(&app, Rect::new(0, 0, 96, 21))); // 14 body rows
        app.pkg_move(30);
        let text = render(&app, 96, 21);
        // Cursor row 30 sits 4 rows above the bottom: 31..=34 still visible.
        assert!(text.contains("pkg30"), "{text}");
        assert!(text.contains("pkg34"), "margin rows missing:\n{text}");
        assert!(!text.contains("pkg35"), "{text}");

        // Reverse: the cursor walks up through the view before it scrolls,
        // so the same window still shows (top row unchanged).
        app.pkg_move(-5);
        let text = render(&app, 96, 21);
        assert!(text.contains("pkg21"), "window moved too early:\n{text}");
        assert!(text.contains("pkg34"), "{text}");
    }

    #[test]
    fn dashboard_arrows_follow_the_focused_pane() {
        let ups: Vec<PendingUpdate> = (0..5)
            .map(|i| upd(&format!("pkg{i}"), "1", "2", SourceId::pacman()))
            .collect();
        let mut scan = scan_with(ups);
        scan.packages.push(pkg("org.app", SourceId::flatpak()));
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        // Sources focus: ↓ moves the cursor, scroll stays.
        app.on_next();
        assert_eq!(app.selected(), Some(1));
        assert_eq!(app.updates_scroll(), 0);
        app.on_prev(); // back to pacman — the pane shows its 5 updates
        assert_eq!(app.selected(), Some(0));
        // Updates focus: ↓ scrolls, cursor stays.
        app.focus_updates();
        app.on_next();
        assert_eq!(app.selected(), Some(0));
        assert_eq!(app.updates_scroll(), 1);
        app.on_prev();
        app.on_prev(); // clamped at 0
        assert_eq!(app.updates_scroll(), 0);
        // Back to sources.
        app.focus_sources();
        app.on_next();
        assert_eq!(app.selected(), Some(1));
    }

    fn cached_brew_scan(ups: Vec<PendingUpdate>) -> ScanResult {
        let mut s = scan_with(ups);
        s.packages.push(pkg("bat", SourceId::brew()));
        s.sources.push(Source {
            id: SourceId::brew(),
            kind: SourceKind::Brew,
            available: true,
            last_scanned: Some(s.scanned_at),
            accurate_updates: false,
            scan_error: None,
        });
        s
    }

    /// A cached brew index is a floor on the dashboard too (#17): never
    /// "up to date", and the pacman-contrib hint stays pacman's.
    #[test]
    fn a_cached_brew_index_reads_as_a_floor() {
        let app = App::new(
            cached_brew_scan(Vec::new()),
            Theme::none(),
            AppOptions::test(),
        );
        let text = render(&app, 120, 30);
        assert!(text.contains("no known updates"), "{text}");
        assert!(!text.contains("up to date"), "{text}");
        assert!(!text.contains("pacman-contrib"), "{text}");
        let brew = app
            .rows()
            .into_iter()
            .find(|r| r.id == "brew")
            .expect("brew row");
        assert!(brew.floor);
    }

    /// The `+` is part of the cell's width: `100+` must not clip to `00+`.
    #[test]
    fn a_floor_count_is_never_clipped() {
        let ups: Vec<_> = (0..100)
            .map(|i| upd(&format!("f{i}"), "1", "2", SourceId::brew()))
            .collect();
        let app = App::new(cached_brew_scan(ups), Theme::none(), AppOptions::test());
        for (w, h) in [(80, 24), (120, 30)] {
            let text = render(&app, w, h);
            // The table row, not the summary line, which says `100+` too.
            let row = text
                .lines()
                .find(|l| l.contains("brew") && !l.contains("cached index"))
                .unwrap_or_else(|| panic!("no brew row at {w}x{h}:\n{text}"));
            assert!(row.contains("100+"), "{w}x{h}: {row:?}");
        }
    }

    /// The selected source's note sits above the findings, so the short
    /// 80x24 pane still says what the `+` means (#17).
    #[test]
    fn the_brew_note_survives_a_short_pane() {
        let ups = vec![upd("linux", "1", "2", SourceId::pacman())];
        let mut app = App::new(cached_brew_scan(ups), Theme::none(), AppOptions::test());
        for _ in 0..app.rows().len() {
            if app.dash_source().is_some_and(|s| s.id == SourceId::brew()) {
                break;
            }
            app.on_next();
        }
        let text = render(&app, 80, 24);
        assert!(text.contains("cached index; run brew update"), "{text}");
    }

    #[test]
    fn a_cached_brew_with_nothing_pending_does_not_say_up_to_date() {
        // pacman has one, so the pane shows brew's own line, not the total.
        let ups = vec![upd("linux", "1", "2", SourceId::pacman())];
        let mut app = App::new(cached_brew_scan(ups), Theme::none(), AppOptions::test());
        for _ in 0..app.rows().len() {
            if app.dash_source().is_some_and(|s| s.id == SourceId::brew()) {
                break;
            }
            app.on_next();
        }
        let text = render(&app, 120, 30);
        assert!(text.contains("No known updates"), "{text}");
    }

    #[test]
    fn stale_counts_hint_appears_only_on_the_qu_fallback() {
        let mut s = scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]);
        s.sources[0].accurate_updates = false;
        let app = App::new(s, Theme::none(), AppOptions::test());
        let text = render(&app, 96, 24);
        assert!(
            text.contains("stale? install pacman-contrib"),
            "hint missing:\n{text}"
        );

        let accurate = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            Theme::none(),
            AppOptions::test(),
        );
        let text = render(&accurate, 96, 24);
        assert!(!text.contains("pacman-contrib"), "{text}");
    }

    #[test]
    fn small_terminal_falls_back_to_the_flat_dashboard() {
        let app = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            Theme::none(),
            AppOptions::test(),
        );
        let text = render(&app, 50, 12);
        assert!(
            !text.contains("pacman cache"),
            "quadrants leaked in:\n{text}"
        );
        assert!(text.contains("Inst."), "{text}");
        assert!(text.contains("1 update"), "{text}");
    }

    #[test]
    fn dashboard_shows_a_scanning_indicator_instead_of_the_scan_age() {
        let mut app = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            Theme::none(),
            AppOptions::test(),
        );
        app.set_scanning(true);
        let text = render(&app, 70, 14);
        assert!(
            text.contains("checking for updates"),
            "indicator missing:\n{text}"
        );
        assert!(!text.contains("scanned "), "stale age shown:\n{text}");
    }

    #[test]
    fn dashboard_sources_table_carries_the_toggles() {
        let mut app = App::new(
            {
                let mut scan = scan_with(vec![upd("linux", "6.9.1", "6.9.2", SourceId::pacman())]);
                scan.packages.push(pkg("org.app", SourceId::flatpak()));
                scan
            },
            Theme::none(),
            AppOptions::test(),
        );
        let text = render(&app, 96, 24);
        // Every source with an update path toggles, clean or not.
        assert!(text.contains("[x] pacman"), "toggle missing:\n{text}");
        assert!(text.contains("[x] flatpak"), "toggle missing:\n{text}");
        assert!(text.contains("space toggle"), "footer missing:\n{text}");
        assert!(text.contains("u update"), "{text}");
        assert!(text.contains("enter open"), "{text}");

        app.toggle_selected(); // pacman off
        let text = render(&app, 96, 24);
        assert!(
            text.contains("[ ] pacman"),
            "untoggled box missing:\n{text}"
        );
    }

    #[test]
    fn dashboard_previews_every_flatpak_installation_before_update() {
        use crate::model::FlatpakScope;
        let mut scan = scan_with(vec![]);
        for root in ["user", "system", "office"] {
            let mut p = pkg("org.test", SourceId::flatpak());
            p.scope = Some(if root == "user" {
                FlatpakScope::User
            } else {
                FlatpakScope::System
            });
            p.installation = Some(root.into());
            scan.packages.push(p);
        }
        let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
        let text = render(&app, 80, 24);
        assert!(!text.contains("sudo"), "only after u: {text}");
        app.armed = Some(app.update_plan());
        let text = render(&app, 80, 24);
        for line in [
            "u again runs these, any other key cancels",
            "root  sudo -v (authenticate)",
            "user  flatpak update --user --noninteractive",
            "root  sudo flatpak update --system --noninteractive",
            "root  sudo flatpak update --installation=office --noninteractive",
            "u run",
            "Review update",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
        assert!(text.contains("sudo -n -v every 60s"), "{text}");
        assert!(!text.contains("sudo -k"), "nothing follows: {text}");
        app.on_next();
        app.toggle_selected();
        assert!(
            !render(&app, 80, 24).contains("u again"),
            "another plan has to be shown again"
        );
        app.armed = Some(app.update_plan());
        assert!(!render(&app, 80, 24).contains("flatpak update"));
        let mut app = App::new(
            scan.clone(),
            Theme::none(),
            AppOptions {
                privilege_tool: None,
                ..AppOptions::test()
            },
        );
        app.armed = Some(app.update_plan());
        assert!(
            render(&app, 80, 24)
                .contains("skip (no privilege tool) flatpak update --installation=office")
        );
        assert!(!render(&app, 80, 24).contains("sudo -v"));
        for name in ["work", "games"] {
            let mut extra = scan.packages.last().unwrap().clone();
            extra.installation = Some(name.into());
            scan.packages.push(extra);
        }
        for (id, kind) in [
            (SourceId::cargo(), SourceKind::Cargo),
            (SourceId::uv(), SourceKind::Uv),
            (SourceId::brew(), SourceKind::Brew),
            (SourceId::rustup(), SourceKind::Rustup),
            (SourceId::pipx(), SourceKind::Pipx),
            (SourceId::gobin(), SourceKind::GoBin),
        ] {
            scan.packages.push(pkg("tool", id.clone()));
            scan.sources.push(Source {
                id,
                kind,
                ..scan.sources[0].clone()
            });
        }
        let mut config = crate::config::Config::default();
        config.update.sudo_loop = true;
        config.update.sudo_loop_interval = 90;
        let mut app = App::new(
            scan,
            Theme::none(),
            AppOptions::from_config(&config, Some("sudo")),
        );
        app.armed = Some(app.update_plan());
        let snapshot = |w, h| {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut shown = None;
            term.draw(|f| shown = draw(f, &app)).unwrap();
            (shown, flatten(term.backend().buffer()))
        };
        let (shown, text) = snapshot(80, 24);
        let plan = shown.expect("all commands fit");
        assert_eq!(plan, app.update_plan());
        assert_eq!(plan.steps.len(), 12);
        // The ASCII panel leaves 76 columns between its padded borders.
        // Compare every row, including continuations, in execution order.
        let mut rows = text
            .lines()
            .rev()
            .skip(2)
            .skip_while(|row| row[2..78].trim().is_empty());
        for step in plan.steps.iter().rev() {
            let command = crate::format::display_command(&crate::executor::effective_command(
                step,
                app.privilege_tool(),
            ));
            let label = if step.privileged { "root" } else { "user" };
            let line = format!("{label}  {command}");
            for chunk in line.as_bytes().chunks(76).rev() {
                let row = rows.next().unwrap();
                assert_eq!(
                    row[2..78].trim_end(),
                    std::str::from_utf8(chunk).unwrap().trim_end(),
                    "{text}"
                );
            }
        }
        assert_eq!(
            rows.next().unwrap()[2..78].trim_end(),
            "root  sudo -v (authenticate)  sudo -n -v every 90s  sudo -k after flatpak"
        );
        assert!(text.contains("sh -c 'd=$(go env GOBIN)"));
        let (shown, text) = snapshot(80, 22);
        assert!(shown.is_none() && text.contains("u blocked"), "{text}");
        assert!(!text.contains(" &"));
        config.update.parallel = true;
        let options = AppOptions::from_config(&config, Some("sudo"));
        let mut app = App::new(app.scan().clone(), Theme::none(), options);
        app.armed = Some(app.update_plan());
        let text = render(&app, 120, 40);
        assert!(text.contains("user  cargo install-update -a &"), "{text}");
        assert!(!text.contains("pacman -Syu &"), "{text}");
    }
    #[test]
    fn paru_holds_survive_retry_and_only_settled_scans_prune_them() {
        use crate::executor::{ExecutionReport, StepReport, StepStatus};
        let mut scan = scan_with(vec![]);
        scan.sources[2].available = true;
        scan.sources[2].last_scanned = Some(Utc::now());
        for name in ["a-bin", "b-bin"] {
            let mut p = pkg(name, SourceId::aur());
            p.foreign = true;
            scan.packages.push(p);
            scan.aur_only.insert(name.into());
        }
        let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
        select_aur(&mut app);
        let original = app.update_plan();
        app.open_packages();
        app.toggle_hold();
        let text = render(&app, 80, 24);
        for phrase in [
            "[held]",
            "Space: toggle",
            "siblings unknown",
            "paru may ask",
        ] {
            assert!(text.contains(phrase), "{text}");
        }
        app.toggle_hold();
        assert_eq!(app.update_plan(), original);
        app.toggle_hold();
        app.on_next();
        app.toggle_hold();
        app.back_packages();
        app.armed = Some(app.update_plan());
        let text = render(&app, 80, 24);
        assert!(
            text.contains("aur 2 held") && text.contains("paru -Syu --ignore a-bin,b-bin"),
            "{text}"
        );
        assert_eq!(app.update_plan().steps[0], original.steps[0]);
        app.toggle_selected();
        assert!(
            !app.update_plan()
                .steps
                .iter()
                .any(|s| s.source_id == SourceId::aur())
        );
        app.toggle_selected();
        app.finish_update(
            &ExecutionReport {
                steps: vec![StepReport {
                    label: "aur".into(),
                    source_id: SourceId::aur(),
                    targets: 1,
                    status: StepStatus::Failed {
                        detail: "exit 1".into(),
                    },
                }],
                log_path: Default::default(),
            },
            &Default::default(),
        );
        let mut partial = scan.clone();
        partial.packages.clear();
        partial.aur_only.clear();
        partial.sources[2].last_scanned = None;
        app.replace_scan_partial(partial);
        app.replace_scan(scan.clone());
        assert_eq!(
            app.update_plan().steps[0].command,
            ["paru", "-Syu", "--ignore", "a-bin,b-bin"]
        );
        scan.packages.retain(|p| p.name != "a-bin");
        app.replace_scan(scan.clone());
        assert_eq!(
            app.update_plan().steps[0].command,
            ["paru", "-Syu", "--ignore", "b-bin"]
        );
        let mut interrupted = App::new(scan.clone(), Theme::none(), AppOptions::test());
        select_aur(&mut interrupted);
        interrupted.open_packages();
        interrupted.toggle_hold();
        interrupted.fail_scan();
        assert!(!interrupted.is_enabled(&SourceId::aur()));
        assert!(interrupted.aur_holds.is_empty());
        scan.aur_only.clear();
        app.replace_scan(scan);
        assert!(!app.is_enabled(&SourceId::aur()));
        app.clear_flash();
        assert!(render(&app, 80, 24).contains("hold no longer verified: b-bin"));
        select_aur(&mut app);
        app.toggle_selected();
        assert!(app.aur_notice.is_none());
        assert_eq!(app.update_plan().steps[0].command, ["paru", "-Syu"]);
    }

    #[test]
    fn reclassified_holds_disable_aur_until_explicit_toggle() {
        let unverified = Some("hold no longer verified: held-bin");
        // (package gone, inventory failed, only -Qo failed, repo version, notice)
        for (gone, unread, unowned, repo, notice) in [
            (true, false, false, None, None),
            (true, false, true, None, None),
            (true, true, false, None, unverified),
            (false, true, false, Some("2"), unverified),
            (false, false, false, None, unverified),
            (
                false,
                false,
                false,
                Some("2"),
                Some("now in extra, pacman manages it: held-bin"),
            ),
        ] {
            let mut scan = scan_with(vec![]);
            scan.sources[2].available = true;
            let mut p = pkg("held-bin", SourceId::aur());
            p.foreign = true;
            scan.packages.push(p);
            scan.aur_only.insert("held-bin".into());
            let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
            select_aur(&mut app);
            app.open_packages();
            app.toggle_hold();
            app.back_packages();
            if gone {
                scan.packages.pop();
            } else {
                let p = scan.packages.last_mut().unwrap();
                p.source_id = SourceId::pacman();
                p.repo_version = repo.map(|v| ("extra".into(), v.to_owned()));
            }
            if unread || unowned {
                scan.overlap_failures.insert(SourceId::pacman());
            }
            if unread {
                let pacman = scan.sources.iter_mut().find(|s| s.id == SourceId::pacman());
                pacman.unwrap().scan_error = Some("pacman -Qi failed".into());
            }
            app.replace_scan(scan.clone());
            app.clear_flash();
            app.replace_scan(scan);
            assert_eq!(app.is_enabled(&SourceId::aur()), notice.is_none());
            let text = render(&app, 80, 24);
            assert_eq!(text.contains("AUR off"), notice.is_some());
            assert!(notice.is_none_or(|n| text.contains(n)), "{text}");
        }
    }

    #[test]
    fn auto_settings_show_every_value_even_on_the_smallest_screen() {
        use crate::tui::input::AutoKey;
        let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
        assert!(render(&app, 80, 24).contains("a auto"), "in the footer");
        app.open_auto();
        app.auto_key(AutoKey::Restarts);
        app.auto_key(AutoKey::Parallel);
        for (w, h) in [(80, 24), (40, 10)] {
            let text = render(&app, w, h);
            for row in [
                "a  full auto         off",
                "p  parallel          on",
                "r  restart services  auto",
                "s  one password      on",
                "n  reboot notice     on",
                "c  cleanup           on",
                "w save  esc close",
            ] {
                assert!(text.contains(row), "{row}: {text}");
            }
        }
        app.set_flash("saved");
        assert!(render(&app, 80, 24).contains("saved"));
    }

    /// The warning fits the smallest supported screen, and the marker stays.
    #[test]
    fn full_auto_warns_first_and_stays_visible() {
        let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
        assert!(!render(&app, 80, 24).contains("full auto on"));
        app.toggle_auto();
        let text = render(&app, 80, 24);
        for part in ["turn on full auto?", "sudo stays unlocked", "y turn on"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(auto_warning_fits(Rect::new(0, 0, 70, 18)));
        assert!(render(&app, 70, 18).contains("y turn on"), "all of it");
        for (w, h) in [(69, 24), (80, 17)] {
            assert!(!auto_warning_fits(Rect::new(0, 0, w, h)));
            assert!(render(&app, w, h).contains("at least 70x18"));
        }
        app.answer_auto_warning(true);
        for (w, h) in [(80, 24), (140, 40), (40, 10), (39, 10)] {
            assert!(render(&app, w, h).contains("full auto on"));
        }
        type Open = fn(&mut App);
        let screens: [(&str, Open); 7] = [
            ("packages", App::open_packages),
            ("overlaps", App::open_overlaps),
            ("storage", App::open_storage),
            ("cleanup", App::open_cleanup),
            ("history", App::open_history),
            ("log", |a| a.open_log("x".into())),
            ("console", |a| {
                a.start_exec(20, 76, crate::tui::app::ExecKind::Update)
            }),
        ];
        for (name, open) in screens {
            open(&mut app);
            let text = render(&app, 80, 24);
            assert!(text.contains("full auto on"), "{name}: {text}");
        }
        app.leave_prompt();
        let text = render(&app, 40, 10);
        assert!(text.contains("[waiting for you]") && text.contains("full auto on"));
    }

    #[test]
    fn dispatch_rechecks_local_repos_for_held_names() {
        use crate::providers::test_support::MockRunner;
        let mut scan = scan_with(vec![]);
        scan.sources[2].available = true;
        let mut p = pkg("held-bin", SourceId::aur());
        p.foreign = true;
        scan.packages.push(p);
        scan.aur_only.insert("held-bin".into());
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        select_aur(&mut app);
        app.open_packages();
        app.toggle_hold();
        let check = |list: &str| {
            crate::tui::check_holds(
                &MockRunner::new().with("pacman -Sl", list, 0),
                &app.update_plan(),
            )
        };
        assert_eq!(check("core bash 5"), Ok(()));
        assert_eq!(
            check("extra held-bin 2").unwrap_err(),
            "Now in a repo - review hold on held-bin"
        );
        assert_eq!(
            check("core bash 5\nbroken").unwrap_err(),
            "Incomplete repo list - review hold on held-bin"
        );
    }

    #[test]
    fn long_paru_hold_list_blocks_an_incomplete_preview() {
        let mut scan = scan_with(vec![]);
        scan.sources[2].available = true;
        for i in 0..30 {
            let name = format!("demo-{i}-{}", "x".repeat(55));
            let mut p = pkg(&name, SourceId::aur());
            p.foreign = true;
            scan.packages.push(p);
            scan.aur_only.insert(name);
        }
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        select_aur(&mut app);
        app.open_packages();
        for _ in 0..30 {
            app.toggle_hold();
            app.on_next();
        }
        app.back_packages();
        app.armed = Some(app.update_plan());
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut shown = None;
        term.draw(|frame| shown = draw(frame, &app)).unwrap();
        assert!(shown.is_none() && flatten(term.backend().buffer()).contains("u blocked"));
    }

    #[test]
    fn holds_require_paru_and_literal_foreign_names() {
        use crate::providers::aur::{AurHelper, HelperChoice};
        for (helper, name) in [
            (AurHelper::Yay, "demo"),
            (AurHelper::Pikaur, "demo"),
            (AurHelper::Paru, "a,b"),
            (AurHelper::Paru, "*"),
            (AurHelper::Paru, "--all"),
        ] {
            let mut scan = scan_with(vec![]);
            scan.sources[2].available = true;
            scan.aur_helper = HelperChoice::Detected(helper);
            let mut p = pkg(name, SourceId::aur());
            p.foreign = true;
            scan.packages.push(p);
            scan.aur_only.insert(name.into());
            let mut app = App::new(scan, Theme::none(), AppOptions::test());
            select_aur(&mut app);
            app.open_packages();
            app.toggle_hold();
            assert!(app.aur_holds.is_empty());
            if helper != AurHelper::Paru {
                assert!(render(&app, 80, 24).contains("not verified"));
            }
        }
    }

    #[test]
    fn the_package_list_shows_a_flash_where_its_keys_were() {
        let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
        app.open_packages();
        let keys = render(&app, 80, 24);
        assert!(keys.contains("sort"), "{keys}");
        app.set_flash("press b again to run: paru -S --rebuild foo");
        let out = render(&app, 80, 24);
        assert!(out.contains("run: paru -S --rebuild foo"), "{out}");
        app.clear_flash();
        assert_eq!(render(&app, 80, 24), keys);
    }

    #[test]
    fn only_an_aur_package_has_a_rebuild_plan() {
        use crate::providers::aur::{AurHelper, HelperChoice};
        let mut scan = scan_with(vec![]);
        scan.sources[2].available = true;
        scan.aur_helper = HelperChoice::Detected(AurHelper::Paru);
        scan.packages.push(pkg("demo-bin", SourceId::aur()));
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.open_packages();
        assert!(app.rebuild_plan().is_none(), "pacman's own packages");
        app.back_packages();
        select_aur(&mut app);
        app.open_packages();
        let plan = app.rebuild_plan().expect("an AUR package");
        assert_eq!(plan.steps[0].command[..3], ["paru", "-S", "--rebuild"]);
    }

    #[test]
    fn package_hold_advice_keeps_full_upgrades() {
        let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
        let plan = app.update_plan();
        app.open_packages();
        let text = render(&app, 80, 24);
        assert!(
            text.contains("IgnorePkg in /etc/pacman.conf") && text.contains("partial upgrade"),
            "{text}"
        );
        assert_eq!(app.update_plan(), plan);
    }
    #[test]
    fn manual_prompt_survives_hiding_and_unrelated_style_output() {
        let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
        app.start_exec(21, 76, crate::tui::app::ExecKind::Update);
        app.exec_feed(b":: Proceed with installation? [Y/n] ");
        app.check_prompt(std::time::Instant::now() + std::time::Duration::from_secs(1));
        assert!(render(&app, 80, 24).contains("waiting for you: confirm manually"));
        app.hide_exec();
        app.exec_feed(b"\x1b[0m");
        assert!(render(&app, 80, 24).contains("input needed: confirm manually / u open"));
    }
    #[test]
    fn system_pane_shows_what_u_will_run() {
        let mut scan = scan_with(vec![
            upd("linux", "6.9.1", "6.9.2", SourceId::pacman()),
            upd("firefox", "127.0", "127.0.1", SourceId::pacman()),
        ]);
        let mut fp = pkg("org.test", SourceId::flatpak());
        fp.scope = Some(crate::model::FlatpakScope::User);
        scan.packages.push(fp);
        let app = App::new(scan, Theme::none(), AppOptions::test());
        let text = render(&app, 96, 24);
        assert!(
            !text.contains("selected"),
            "all of them is the normal case:\n{text}"
        );

        // A clean machine still runs its tools; only toggling every source
        // off empties the plan.
        let mut off = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        assert!(!off.update_plan().is_empty(), "clean sources still run");
        off.toggle_selected();
        assert!(off.dash_source().is_some());
        let text = render(&off, 96, 24);
        assert!(text.contains("nothing to run"), "{text}");
    }

    #[test]
    fn unknown_new_version_renders_as_a_question_mark() {
        let app = App::new(
            scan_with(vec![upd(
                "org.gnome.Calculator",
                "49.2",
                "",
                SourceId::pacman(),
            )]),
            Theme::none(),
            AppOptions::test(),
        );
        // The updates pane renders the transition with a dim ? for the
        // unknown target version.
        let text = render(&app, 96, 24);
        assert!(text.contains("49.2 -> ?"), "dangling arrow:\n{text}");
    }

    use crate::executor::{ExecutionReport, StepReport, StepStatus};
    use std::path::PathBuf;

    fn report() -> ExecutionReport {
        ExecutionReport {
            steps: vec![StepReport {
                label: "flatpak".to_string(),
                source_id: SourceId::flatpak(),
                targets: 2,
                status: StepStatus::Succeeded,
            }],
            log_path: PathBuf::from("/tmp/paclens/2026-06-12.log"),
        }
    }

    #[test]
    fn finished_update_shows_its_outcome_on_the_dashboard() {
        let mut app = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            Theme::none(),
            AppOptions::test(),
        );
        app.finish_update(&report(), &Default::default());
        let text = render(&app, 96, 24);
        assert!(text.contains("paclens"), "{text}");
        assert!(
            text.contains("last run      1 ok"),
            "outcome missing:\n{text}"
        );
    }

    // --- package list ---
    fn rich_pkg(name: &str, reason: InstallReason, size: Option<u64>, depends: &[&str]) -> Package {
        Package {
            install_reason: reason,
            size_bytes: size,
            depends_on: depends.iter().map(|d| d.to_string()).collect(),
            ..pkg(name, SourceId::pacman())
        }
    }

    fn pkg_scan() -> ScanResult {
        let mut s = scan_with(Vec::new());
        s.packages = vec![
            rich_pkg(
                "firefox",
                InstallReason::Explicit,
                Some(240_000_000),
                &["glibc"],
            ),
            rich_pkg("glibc", InstallReason::Dependency, Some(50_000_000), &[]),
            rich_pkg("bash", InstallReason::Explicit, None, &["glibc"]),
        ];
        s
    }

    fn pkg_app() -> App {
        let mut app = App::new(pkg_scan(), Theme::none(), AppOptions::test());
        app.open_packages(); // dashboard row 0 = pacman
        app
    }

    #[test]
    fn package_list_renders_columns_rows_and_footer() {
        let text = render(&pkg_app(), 100, 18);
        assert!(text.contains("pacman"), "title missing:\n{text}");
        assert!(text.contains("3 packages"), "count missing:\n{text}");
        for col in ["Name", "Version", "Type", "Size"] {
            assert!(text.contains(col), "column {col} missing:\n{text}");
        }
        // KIND is Flatpak-only (#55) — on pacman it was a column of em dashes.
        assert!(!text.contains("KIND"), "KIND on a pacman list:\n{text}");
        // The description lives in the pane, never in a column (#56).
        assert!(!text.contains("DESCRIPTION"), "description column:\n{text}");
        assert!(text.contains("firefox"), "{text}");
        assert!(text.contains("explicit"), "{text}");
        assert!(text.contains("dependency"), "{text}");
        assert!(text.contains("228.88 MiB"), "size missing:\n{text}");
        // Header summary line.
        assert!(text.contains("2 explicit"), "summary missing:\n{text}");
        assert!(text.contains("1 dependencies"), "summary missing:\n{text}");
        assert!(
            text.contains("276.57 MiB total"),
            "summary missing:\n{text}"
        );
        assert!(text.contains("/ filter"), "footer missing:\n{text}");
        assert!(text.contains("[ ] pane"), "footer missing:\n{text}");
    }

    #[test]
    fn the_table_ends_where_its_columns_do_so_the_pane_gets_the_rest() {
        // Wide: the pane stops at its cap and the table keeps the rest, which
        // goes to NAME rather than sitting dead against the divider.
        let text = render(&pkg_app(), 200, 18);
        let header = text
            .lines()
            .find(|l| l.contains("Name") && l.contains("Size"))
            .expect("header row");
        let divider = header.rfind('|').unwrap_or(0);
        assert!(
            divider >= 200 - PANE_MAX_WIDTH as usize - 6,
            "pane grew past its cap:\n{text}"
        );
        // Modest width: no room for the column, so no dead strip either — the
        // divider follows SIZE.
        let text = render(&pkg_app(), 110, 18);
        let header = text
            .lines()
            .find(|l| l.contains("Name") && l.contains("Size"))
            .expect("header row");
        let size_end = header.find("Size").unwrap_or(0) + "Size".len();
        let gap = header[size_end..]
            .find('|')
            .expect("the pane divider follows the last column");
        assert!(gap <= 2, "dead strip between table and pane:\n{text}");
    }

    #[test]
    fn name_column_takes_what_it_needs_within_its_cap() {
        use PkgRow;
        let scan = pkg_scan();
        let rows: Vec<PkgRow<'_>> = scan.packages.iter().map(PkgRow::Pkg).collect();
        // Short names sit on the floor; the cap never pushes below it.
        assert_eq!(name_column_width(&rows, 40), 12);
        assert_eq!(name_column_width(&rows, 5), 12, "never below the floor");
        // A header sets the floor: "• pending updates (9)" is wider than any
        // of these names.
        let mut with_header = vec![PkgRow::Header("pending updates", 9)];
        with_header.extend(scan.packages.iter().map(PkgRow::Pkg));
        assert_eq!(name_column_width(&with_header, 40), 21);
    }

    #[test]
    fn no_dead_strip_between_table_and_pane_at_any_width() {
        // A long name is what pushes the columns past the point where a
        // DESCRIPTION column still fits — the width in between used to fall
        // between the table and the pane and be drawn by neither.
        let mut s = pkg_scan();
        s.packages[0].name = "heroic-games-launcher-bin-extra".to_string();
        for p in &mut s.packages {
            // Real descriptions, so trailing blanks cannot be mistaken for
            // layout: what is measured is where the columns end.
            p.description = Some(
                "a description long enough to fill whatever column it is given here".to_string(),
            );
        }
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        for w in (100..=200).step_by(5) {
            let text = render(&app, w, 12);
            let body = text
                .lines()
                .find(|l| l.contains("228.88 MiB"))
                .expect("a package row");
            let inner = body.get(1..body.len() - 1).expect("inside the border");
            let divider = inner.rfind('|').expect("the pane divider");
            let ends = inner[..divider].trim_end().chars().count();
            assert!(
                divider - ends <= 3,
                "{} dead columns at width {w}:\n{text}",
                divider - ends
            );
        }
    }

    #[test]
    fn a_pending_update_reads_accented_under_the_size_sort() {
        let mut s = pkg_scan();
        s.updates = vec![upd("glibc", "1", "2", SourceId::pacman())];
        let mut app = App::new(s, Theme::dark(), AppOptions::test());
        app.open_packages();
        assert_eq!(app.pkg_sort(), crate::tui::app::PkgSort::Size);
        // Off the pending row: the cursor's own highlight would mask it.
        app.pkg_move(1);
        assert_ne!(
            app.selected_package().map(|p| p.name.as_str()),
            Some("glibc")
        );

        // Read the styles back: the pending row's name carries the accent,
        // an up-to-date one does not.
        let backend = TestBackend::new(120, 16);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| {
                draw(frame, &app);
            })
            .expect("draw");
        let buf = terminal.backend().buffer().clone();
        let accent = Theme::dark().accent.fg;
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .filter_map(|x| buf.cell((x, y)).map(|c| c.symbol().to_string()))
                    .collect()
            })
            .collect();
        // The pane titles its report with the same name in the same accent,
        // so only look left of the divider.
        let divider = rows
            .iter()
            .find(|l| l.contains("Name"))
            .and_then(|l| l.rfind('|'))
            .unwrap_or(usize::MAX);
        let name_fg = |needle: &str| {
            for (y, row) in rows.iter().enumerate() {
                match row.find(needle) {
                    Some(col) if col < divider => {
                        return buf.cell((col as u16, y as u16)).and_then(|c| c.style().fg);
                    }
                    _ => {}
                }
            }
            None
        };
        assert_eq!(name_fg("glibc"), accent, "pending row is not accented");
        assert_ne!(name_fg("bash"), accent, "an up-to-date row was accented");
    }

    #[test]
    fn a_cramped_table_keeps_the_version_not_the_reason() {
        let s = pkg_scan();

        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        let text = render(&app, 56, 14);
        assert!(text.contains("Version"), "version dropped:\n{text}");
        assert!(
            !text.contains("Type"),
            "reason survived the squeeze:\n{text}"
        );
        assert!(!text.contains("Size"), "size survived the squeeze:\n{text}");
    }

    #[test]
    fn group_headers_are_set_like_headers_not_like_rows() {
        let mut s = pkg_scan();
        s.updates = vec![upd("glibc", "1", "2", SourceId::pacman())];
        let mut app = App::new(s, Theme::dark(), AppOptions::test());
        app.open_packages();

        let backend = TestBackend::new(120, 16);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| {
                draw(frame, &app);
            })
            .expect("draw");
        let buf = terminal.backend().buffer().clone();
        let style_of = |needle: &str| {
            for y in 0..buf.area.height {
                let row: String = (0..buf.area.width)
                    .filter_map(|x| buf.cell((x, y)).map(|c| c.symbol().to_string()))
                    .collect();
                if let Some(col) = row.find(needle) {
                    return buf.cell((col as u16, y)).map(|c| c.style());
                }
            }
            None
        };
        let theme = Theme::dark();
        let bold = |s: Option<Style>| s.is_some_and(|s| s.add_modifier.contains(Modifier::BOLD));
        assert!(
            bold(style_of("Pending Updates")),
            "pending header is not set apart"
        );
        assert_eq!(
            style_of("Pending Updates").and_then(|s| s.fg),
            theme.accent.fg,
            "the pending group is the accent's own meaning"
        );
        assert!(
            bold(style_of("Up To Date")),
            "up-to-date header is not set apart"
        );
    }

    #[test]
    fn the_columns_move_by_one_for_every_column_of_width() {
        // #57: NAME used to follow one rule in a narrow table and another in a
        // full one, so the surviving column landed somewhere else entirely.
        // Inside either mode the layout must now walk, not jump.
        let app = pkg_app();
        let version_at = |w: u16| -> Option<usize> {
            let text = render(&app, w, 10);
            text.lines().find(|l| l.contains("Name"))?.find("Version")
        };
        for band in [50u16..57, 60..80] {
            let mut last: Option<usize> = None;
            for w in band {
                let Some(x) = version_at(w) else { continue };
                if let Some(prev) = last {
                    assert_eq!(
                        x,
                        prev + 1,
                        "VERSION jumped from {prev} to {x} between widths {} and {w}",
                        w - 1
                    );
                }
                last = Some(x);
            }
            assert!(last.is_some(), "VERSION never rendered");
        }
    }

    #[test]
    fn the_filter_line_says_which_field_matched() {
        let mut s = pkg_scan();
        s.packages[1].description = Some("the GNU C library and firefox's floor".to_string());
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        app.start_filter();
        for c in "firefox".chars() {
            app.filter_push(c);
        }
        let text = render(&app, 120, 14);
        assert!(text.contains("2 of 3"), "counts missing:\n{text}");
        assert!(text.contains("1 by name"), "fields missing:\n{text}");
        assert!(text.contains("1 by description"), "fields missing:\n{text}");
    }

    #[test]
    fn a_name_only_filter_does_not_explain_itself() {
        let mut app = pkg_app();
        app.start_filter();
        for c in "fire".chars() {
            app.filter_push(c);
        }
        let text = render(&app, 120, 14);
        assert!(text.contains("1 of 3"), "counts missing:\n{text}");
        assert!(
            !text.contains("by name"),
            "noise on the ordinary case:\n{text}"
        );
    }

    #[test]
    fn a_held_db_lock_leads_the_findings_and_a_free_one_is_absent() {
        use crate::analyzer::dblock::DbLock;
        use crate::analyzer::kernel::RunningKernel;
        let mut s = scan_with(Vec::new());
        let mut kernel = pkg("linux-cachyos", SourceId::pacman());
        kernel.version = "7.2.3-1".to_string();
        s.packages = vec![kernel];
        s.kernel = Some(RunningKernel {
            release: "7.2.2-1-cachyos".to_string(),
            modules_present: false,
            updated: Vec::new(),
        });
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        let text = render(&app, 100, 24);
        assert!(!text.contains("pacman db"), "furniture:\n{text}");
        app.set_db_lock(DbLock::Held {
            pid: 4242,
            name: "pacman".into(),
            confidence: crate::model::Confidence::Inferred,
        });
        // 80 columns: the row's narrowest, where a cut hedge would read as fact.
        let text = render(&app, 80, 24);
        let row = |needle: &str| text.lines().position(|l| l.contains(needle));
        assert!(text.contains("likely pacman"), "{text}");
        assert!(text.contains("blocked by pacman db"), "plan row:\n{text}");
        assert!(
            text.contains("likely held by pacman (pid 4242) - wait for it"),
            "the whole sentence rides the border before `u`:\n{text}"
        );
        assert!(
            row("pacman db") < row("reboot"),
            "the lock must lead the findings:\n{text}"
        );
    }

    #[test]
    fn every_lock_sentence_survives_the_80_column_border_under_every_tool() {
        use crate::analyzer::dblock::DbLock;
        use crate::model::Confidence::{Confirmed, Inferred};
        let held = |name: &str, confidence| DbLock::Held {
            pid: 4_194_304,
            name: name.into(),
            confidence,
        };
        for tool in ["sudo", "doas", "pkexec"] {
            for lock in [
                held("pacman-static", Confirmed),
                held("pacman-static", Inferred),
                held("pamac-daemon", Inferred),
                DbLock::Stale,
                DbLock::Unknown,
            ] {
                let opts = AppOptions {
                    privilege_tool: Some(tool),
                    ..AppOptions::test()
                };
                let mut app = App::new(scan_with(Vec::new()), Theme::none(), opts);
                app.review_later = true;
                let sentence = app
                    .theme
                    .glyphs
                    .prose(lock.explain(Some(tool)).unwrap_or_default());
                app.set_db_lock(lock);
                let text = render(&app, 80, 24);
                assert!(text.contains(&sentence), "{tool}: cut:\n{text}");
            }
        }
    }

    #[test]
    fn stale_services_name_the_key_and_apps_are_told_apart() {
        let stale = |unit: &str| crate::analyzer::services::StaleProcess {
            pid: 1,
            comm: "x".into(),
            unit: Some(unit.into()),
            scope: Some(crate::analyzer::services::UnitScope::User),
            file: "/usr/lib/x".into(),
        };
        let mut s = scan_with(Vec::new());
        s.stale_processes = vec![stale("a.service"), stale("app-b.scope")];
        let app = App::new(s.clone(), Theme::none(), AppOptions::test());
        let text = render(&app, 80, 24);
        assert!(text.contains("1 stale   S restart"), "{text}");
        s.stale_processes.remove(0);
        let app = App::new(s, Theme::none(), AppOptions::test());
        assert!(render(&app, 80, 24).contains("1 app to reopen"));
    }

    #[test]
    fn a_finished_update_offers_the_restart_key_only_when_there_is_something() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.start_exec(21, 76, crate::tui::app::ExecKind::Update);
        app.exec_finish(crate::executor::ExecutionReport {
            steps: Vec::new(),
            log_path: "x".into(),
        });
        assert!(!render(&app, 80, 24).contains("S restart services"));
        app.restart_ready = true;
        let text = render(&app, 80, 24);
        assert!(text.contains("S restart services"), "{text}");
        assert!(text.contains("back to the dashboard"), "{text}");
    }

    #[test]
    fn the_system_pane_reports_a_kernel_that_needs_a_reboot() {
        use crate::analyzer::kernel::RunningKernel;
        let mut s = scan_with(Vec::new());
        let mut kernel = pkg("linux-cachyos", SourceId::pacman());
        kernel.version = "7.2.3-1".to_string();
        s.packages = vec![kernel];
        s.kernel = Some(RunningKernel {
            release: "7.2.2-1-cachyos".to_string(),
            modules_present: false,
            updated: Vec::new(),
        });
        let app = App::new(s.clone(), Theme::none(), AppOptions::test());
        let text = render(&app, 100, 24);
        assert!(text.contains("reboot"), "no reboot row:\n{text}");
        assert!(
            text.contains("due - modules gone"),
            "the stronger case must reach the pane:\n{text}"
        );

        // Running what is installed: the row is not furniture.
        s.packages[0].version = "7.2.2-1".to_string();
        let app = App::new(s, Theme::none(), AppOptions::test());
        let text = render(&app, 100, 24);
        assert!(
            !text.contains("reboot"),
            "furniture on a healthy system:\n{text}"
        );
    }

    #[test]
    fn the_mirror_row_takes_the_host_only_when_all_of_it_fits() {
        let long = "2 days behind · m.org";
        let n = long.chars().count();
        assert_eq!(mirror_value("2 days behind".into(), "m.org", n), long);
        assert_eq!(
            mirror_value("2 days behind".into(), "m.org", n - 1),
            "2 days behind"
        );
    }

    #[test]
    fn the_system_pane_reports_a_core_mirror_behind_arch_and_nothing_else() {
        use crate::providers::mirror::MirrorCheck;
        let mut s = scan_with(Vec::new());
        let check = |mirror| MirrorCheck {
            server: "https://mirror.example.org/arch/core/os/x86_64".into(),
            mirror,
            reference: Some(1_793_902_445),
        };
        s.mirror = Some(check(Some(1_793_902_445 - 2 * 86_400)));
        let app = App::new(s.clone(), Theme::none(), AppOptions::test());
        let text = render(&app, 80, 24);
        assert!(text.contains("core mirror"), "no mirror row:\n{text}");
        assert!(text.contains("2 days behind"), "{text}");
        assert!(!text.contains("mirror.example"), "cut host at 80:\n{text}");
        let wide = render(
            &App::new(s.clone(), Theme::none(), AppOptions::test()),
            200,
            50,
        );
        assert!(
            wide.contains("2 days behind - mirror.example.org"),
            "{wide}"
        );

        // Unknown stays in `status`; current is not furniture.
        for m in [None, Some(1_793_902_445 - 60)] {
            s.mirror = Some(check(m));
            let app = App::new(s.clone(), Theme::none(), AppOptions::test());
            let text = render(&app, 80, 24);
            assert!(!text.contains("mirror"), "furniture:\n{text}");
        }
    }

    #[test]
    fn the_cleanup_screen_names_who_shipped_the_packages_no_repo_carries() {
        let mut s = scan_with(Vec::new());
        let mut stranded = pkg("cachyos-hello", SourceId::pacman());
        stranded.foreign = true;
        stranded.signed = true;
        stranded.packager = Some("CachyOS".to_string());
        let mut built_here = pkg("antigravity", SourceId::aur());
        built_here.foreign = true;
        built_here.signed = false;
        built_here.packager = None;
        s.packages = vec![stranded, built_here];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 110, 30);
        assert!(text.contains("no repository"), "row missing:\n{text}");
        assert!(
            text.contains("1 packaged by CachyOS"),
            "the explanation is who shipped it:\n{text}"
        );
    }

    #[test]
    fn the_cleanup_screen_never_suggests_restarting_a_session_scope() {
        use crate::analyzer::services::{StaleProcess, UnitScope};
        let mut s = scan_with(Vec::new());
        s.stale_processes = vec![
            StaleProcess {
                pid: 1,
                comm: "pipewire".to_string(),
                unit: Some("pipewire.service".to_string()),
                scope: Some(UnitScope::User),
                file: "/usr/lib/libc.so.6".to_string(),
            },
            StaleProcess {
                pid: 2,
                comm: "Hyprland".to_string(),
                unit: Some("session-9.scope".to_string()),
                scope: Some(UnitScope::User),
                file: "/usr/lib/libc.so.6".to_string(),
            },
            StaleProcess {
                pid: 3,
                comm: "dbus-broker".to_string(),
                unit: Some("dbus-broker.service".to_string()),
                scope: Some(UnitScope::User),
                file: "/usr/lib/libc.so.6".to_string(),
            },
        ];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 110, 30);
        assert!(text.contains("stale services"), "row missing:\n{text}");
        assert!(text.contains("[inferred]"), "label missing:\n{text}");
        assert!(
            text.contains("systemctl --user restart pipewire.service"),
            "command missing:\n{text}"
        );
        assert!(
            text.contains("log out and back in"),
            "scope advice missing:\n{text}"
        );
        assert!(
            !text.contains("restart session-9.scope"),
            "invalid command:\n{text}"
        );
        assert!(
            !text.contains("restart dbus-broker.service"),
            "session-ending command:\n{text}"
        );
    }

    #[test]
    fn the_dashboard_counts_services_wanting_a_restart() {
        use crate::analyzer::services::{StaleProcess, UnitScope};
        let mut s = scan_with(Vec::new());
        s.stale_processes = vec![StaleProcess {
            pid: 1,
            comm: "pipewire".to_string(),
            unit: Some("pipewire.service".to_string()),
            scope: Some(UnitScope::User),
            file: "/usr/lib/libc.so.6".to_string(),
        }];
        let app = App::new(s, Theme::none(), AppOptions::test());
        let text = render(&app, 100, 24);
        assert!(text.contains("1 stale"), "attention row:\n{text}");

        // Nothing stale: no row, the way the reboot row behaves.
        let app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        let text = render(&app, 100, 24);
        assert!(!text.contains(" stale"), "furniture:\n{text}");
    }

    #[test]
    fn the_cleanup_screen_lists_config_leftovers_as_copiable_text() {
        use crate::analyzer::pacfiles::{PacFile, PacFileKind};
        let mut s = scan_with(Vec::new());
        s.pacfiles = (0..5)
            .map(|i| PacFile {
                path: format!("/etc/conf{i}.conf.pacnew"),
                kind: PacFileKind::Pacnew,
                modified_secs: Some(100 - i),
            })
            .collect();
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 110, 26);
        assert!(text.contains("config leftovers"), "row missing:\n{text}");
        assert!(text.contains("pacdiff"), "suggestion missing:\n{text}");
        // Named, not just counted — but capped, with the rest behind pacdiff.
        assert!(text.contains("/etc/conf0.conf"), "{text}");
        assert!(
            text.contains("2 more"),
            "the cap must say what it hid:\n{text}"
        );
        assert!(!text.contains("--noconfirm"), "{text}");
    }

    #[test]
    fn a_clean_system_still_gets_a_config_leftovers_row() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 110, 26);
        assert!(
            text.contains("config leftovers"),
            "the row must say none rather than vanish:\n{text}"
        );
        assert!(!text.contains("pacdiff"), "nothing to suggest:\n{text}");
    }

    #[test]
    fn brackets_move_the_split() {
        fn divider(app: &App) -> usize {
            let text = render(app, 140, 18);
            // The outer panel border is a '|' too — look inside it.
            text.lines()
                .find(|l| l.contains("Name"))
                .and_then(|l| l.get(1..l.len() - 1))
                .and_then(|l| l.rfind('|'))
                .unwrap_or(0)
        }
        let mut app = pkg_app();
        let start = divider(&app);
        app.resize_pane(6); // ] — a wider pane starts further left
        let wider = divider(&app);
        assert!(
            wider < start,
            "] did not widen the pane: {wider} vs {start}"
        );
        app.resize_pane(-12); // [ — past the start, the other way
        assert!(divider(&app) > wider, "[ did not narrow the pane");
    }

    #[test]
    fn pane_sits_beside_the_table_when_wide_and_under_it_when_narrow() {
        let app = pkg_app();
        // Wide: the pane shares rows with the table, so one line carries both.
        let wide = render(&app, 120, 18);
        assert!(
            wide.lines().any(|l| l.contains("firefox")
                && l.contains("228.88 MiB")
                && l.contains("no description")),
            "pane is not beside the table:\n{wide}"
        );
        // Narrow: it stacks, so no line carries both.
        let narrow = render(&app, 70, 22);
        assert!(
            !narrow
                .lines()
                .any(|l| l.contains("228.88 MiB") && l.contains("no description")),
            "pane is not under the table:\n{narrow}"
        );
        assert!(narrow.contains("no description"), "pane missing:\n{narrow}");
    }

    #[test]
    fn a_flatpak_list_names_the_installation_each_app_is_in() {
        // One flatpak source, two installations (design §13). The list is
        // where they separate: TYPE would be a column of em dashes, since
        // flatpak records no install reason.
        let mut s = scan_with(Vec::new());
        let mut user = pkg("org.gnome.Calculator", SourceId::flatpak());
        user.scope = Some(crate::model::FlatpakScope::User);
        user.description = Some("Calculator".to_string());
        let mut system = pkg("org.gimp.GIMP", SourceId::flatpak());
        system.scope = Some(crate::model::FlatpakScope::System);
        system.description = Some("GIMP".to_string());
        s.packages = vec![user, system];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.on_next(); // flatpak
        app.open_packages();
        let text = render(&app, 130, 18);
        assert!(text.contains("Where"), "column header missing:\n{text}");
        assert!(text.contains("user"), "{text}");
        assert!(text.contains("system"), "{text}");
        // And the pane names it for the row under the cursor.
        assert!(text.contains("installation"), "pane line missing:\n{text}");
    }

    #[test]
    fn the_reason_sort_groups_a_flatpak_list_by_installation() {
        let mut s = scan_with(Vec::new());
        let mut user = pkg("org.gnome.Calculator", SourceId::flatpak());
        user.scope = Some(crate::model::FlatpakScope::User);
        let mut system = pkg("org.gimp.GIMP", SourceId::flatpak());
        system.scope = Some(crate::model::FlatpakScope::System);
        s.packages = vec![user, system];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.on_next();
        app.open_packages();
        while app.pkg_sort() != crate::tui::app::PkgSort::Reason {
            app.cycle_sort();
        }
        let text = render(&app, 130, 18).to_lowercase();
        let user_at = text.find("user apps").expect("user group");
        let system_at = text.find("system apps").expect("system group");
        assert!(user_at < system_at, "user comes first:\n{text}");
    }

    #[test]
    fn package_list_marks_runtimes_in_the_kind_column() {
        let mut s = scan_with(Vec::new());
        let mut platform = pkg("org.gnome.Platform", SourceId::flatpak());
        platform.runtime = true;
        platform.description = Some("GNOME Platform".to_string());
        let mut calc = pkg("org.gnome.Calculator", SourceId::flatpak());
        calc.description = Some("Calculator".to_string());
        s.packages = vec![platform, calc];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.on_next(); // select flatpak on the dashboard
        app.open_packages();
        // Flatpak IDs are long: below this the table drops to name + reason.
        let text = render(&app, 130, 18);
        assert!(text.contains("KIND"), "kind column missing:\n{text}");
        assert!(text.contains("runtime"), "kind missing:\n{text}");
        assert!(text.contains("app"), "kind missing:\n{text}");
        // The pane carries the selected row's description (#56).
        assert!(text.contains("Calculator"), "description missing:\n{text}");
        assert!(text.contains("1 runtimes"), "summary missing:\n{text}");
    }

    #[test]
    fn filter_line_shows_query_and_counts() {
        let mut app = pkg_app();
        app.start_filter();
        app.filter_push('f');
        app.filter_push('x');
        let text = render(&app, 78, 18);
        assert!(text.contains("/fx"), "query missing:\n{text}");
        assert!(text.contains("1 of 3"), "counts missing:\n{text}");
        assert!(text.contains("firefox"), "{text}");
        assert!(!text.contains("glibc"), "filtered row leaked:\n{text}");
        assert!(
            text.contains("enter apply"),
            "filter footer missing:\n{text}"
        );
    }

    #[test]
    fn long_downgrade_command_is_one_commented_row_at_80x24() {
        let mut scan = pkg_scan();
        let name = "firefox-developer-edition-with-extra-language-packs";
        scan.packages[0].name = name.into();
        scan.packages[0].version = "99-1".into();
        scan.cached_archives = Some(vec![format!("{name}-1-1-any.pkg.tar.zst")]);
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.set_history("");
        app.open_packages();
        app.toggle_why();
        let text = render(&app, 80, 24);
        let row = text.lines().find(|l| l.contains("pacman -U")).unwrap();
        assert!(
            row.trim_matches('|').trim().starts_with("# sudo pacman -U")
                && row.trim_matches('|').trim().ends_with("... [truncated]"),
            "{text}"
        );
        assert!(!text.contains(".pkg.tar.zst"), "{text}");
        assert!(
            text.contains(&format!("full command: paclens why {name}")),
            "{text}"
        );
    }

    #[test]
    fn why_rows_skip_overflowing_separator() {
        let rows = wrap_lines(vec![Line::raw("abcd efgh")], 4);
        assert_eq!(
            rows.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["abcd", "efgh"]
        );
    }

    #[test]
    fn why_rows_keep_wide_graphemes_and_long_words() {
        let rows = wrap_lines(vec![Line::raw("abc 界界界xyz")], 4);
        assert!(rows.iter().all(|row| row.width() <= 4));
        assert_eq!(
            rows.iter().map(ToString::to_string).collect::<String>(),
            "abc 界界界xyz"
        );
    }

    #[test]
    fn downgrade_why_expands_and_scrolls_at_80x24() {
        let mut scan = pkg_scan();
        scan.packages[1].version = "99-1".into();
        scan.cached_archives = Some(
            (1..=20)
                .map(|v| format!("glibc-{v}-1-any.pkg.tar.zst"))
                .collect(),
        );
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.set_history("");
        app.open_packages();
        app.on_next();
        assert!(render(&app, 80, 24).contains("20 older in cache"));
        app.toggle_why();
        assert_eq!(app.input_mode(), crate::tui::app::InputMode::Why);
        let text = render(&app, 80, 24);
        for expected in [
            "IgnorePkg",
            "Dependents at risk: bash, firefox",
            "no matching .sig",
            "sudo pacman -U /var/cache/pacman/pkg/glibc-20-1-any.pkg.tar.zst",
        ] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
        let (_, limit) = expanded_why(&app, Rect::new(0, 0, 80, 24));
        assert!(limit > 0);
        app.why_scroll = Some(limit);
        assert!(render(&app, 80, 24).contains("glibc-1-1-any.pkg.tar.zst"));
        app.back_packages();
        assert_eq!(app.input_mode(), crate::tui::app::InputMode::Packages);
    }

    #[test]
    fn a_ratio_bar_is_full_only_for_all_of_it() {
        let cells = |part, whole| {
            let bar = ratio_bar(Style::new(), Style::new(), part, whole, 6);
            let text: String = bar.iter().map(|s| s.content.as_ref()).collect();
            assert_eq!(text.chars().count(), 6);
            text
        };
        assert_eq!(cells(0, 10), "──────");
        assert_eq!(cells(1, 1000), "╸─────", "something is not nothing");
        assert_eq!(cells(5, 10), "━━━───");
        assert_eq!(cells(999, 1000), "━━━━━╸", "not done yet");
        assert_eq!(cells(10, 10), "━━━━━━");
        for (part, whole, width) in [(0, 0, 6), (3, 2, 6), (1, 2, 0)] {
            assert!(ratio_bar(Style::new(), Style::new(), part, whole, width).is_empty());
        }
    }

    #[test]
    fn a_version_keeps_the_parts_that_did_not_change() {
        for (old, new, same) in [
            ("1.92.0-1", "1.93.0-1", "1."),
            ("3.12.1-2", "3.12.1-3", "3.12.1-"),
            ("1:1.0", "2:1.0", ""),
            ("1.2", "1.20", "1."),
            ("", "1.0", ""),
            ("1.0-é1", "1.0-é2", "1.0-"),
        ] {
            assert_eq!(&new[..same_version_start(old, new)], same, "{old} {new}");
        }
    }

    #[test]
    fn dark_and_light_keep_the_same_facts() {
        let mut app = pkg_app();
        for screen in 0..8 {
            match screen {
                0 => app.back_packages(),
                1 => app.open_packages(),
                2 => app.open_cleanup(),
                3 => app.open_storage(),
                4 => app = history_app(),
                5 => {
                    app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
                    app.open_overlaps();
                }
                6 => app.toggle_why(),
                _ => app.toggle_help(),
            }
            for (w, h) in [(80, 24), (130, 34)] {
                app.theme = Theme::resolve(crate::config::ColorTheme::Dark, false);
                let dark = render(&app, w, h);
                app.theme = Theme::resolve(crate::config::ColorTheme::Light, false);
                assert_eq!(dark, render(&app, w, h));
            }
        }
    }

    #[test]
    fn no_color_chrome_is_ascii_across_screens() {
        let mut app = pkg_app();
        assert!(render(&app, 80, 24).is_ascii());
        app.back_packages();
        assert!(render(&app, 80, 24).is_ascii());
        app.toggle_help();
        assert!(render(&app, 80, 24).is_ascii());
        let text = render(&history_app(), 80, 24);
        assert!(text.is_ascii(), "{text}");
    }

    #[test]
    fn a_four_digit_size_keeps_its_first_digit() {
        let mut scan = pkg_scan();
        scan.packages[0].size_bytes = Some(1012 * 1024 * 1024);
        for theme in [Theme::none(), Theme::dark()] {
            let mut app = App::new(scan.clone(), theme, AppOptions::test());
            app.open_packages();
            let text = render(&app, 80, 24);
            assert!(text.contains("1012.00 MiB"), "{text}");
        }
    }

    #[test]
    fn wide_dashboard_keeps_counts_near_the_source_and_lists_whole_names() {
        let app = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            Theme::none(),
            AppOptions::test(),
        );
        let text = render(&app, 210, 44);
        let row = source_row(&text, "pacman");
        assert!(
            row.contains("linux") && row.trim_start().find("1").is_some_and(|x| x < 45),
            "{row}"
        );
    }

    #[test]
    fn review_blocks_a_clipped_secondary_action() {
        let mut app = pkg_app();
        let mut plan = app.update_plan();
        plan.steps[0].command = vec!["cp".into(), "z".repeat(1200)];
        app.armed = Some(plan.clone());
        for key in ["x", "R", "b", "a", "p"] {
            app.review_key = key;
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
            let mut shown = None;
            terminal.draw(|f| shown = draw(f, &app)).unwrap();
            assert_eq!(shown, None);
            assert!(render(&app, 80, 24).contains("blocked: enlarge"));
            terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
            terminal.draw(|f| shown = draw(f, &app)).unwrap();
            assert_eq!(shown.as_ref(), Some(&plan));
            assert!(render(&app, 120, 40).contains(&format!("{key} run")));
        }
    }

    #[test]
    fn a_measured_scan_keeps_its_count_beside_the_bar() {
        let mut app = mid_scan_after(&[], true);
        app.theme = Theme::dark();
        app.set_phase(SourceId::pacman(), crate::scanner::Phase::Reading(812));
        let text = render(&app, 130, 34);
        assert!(text.contains("read 812/1840"), "{text}");
        app.set_phase(SourceId::pacman(), crate::scanner::Phase::Measuring(4, 10));
        let text = render(&app, 130, 34);
        assert!(
            text.contains("sizes 4/10") && text.contains("━━━━──────"),
            "{text}"
        );
        app.set_phase(SourceId::pacman(), crate::scanner::Phase::Checking);
        let text = render(&app, 130, 34);
        assert!(text.contains("checking"), "no number, no bar:\n{text}");
    }

    #[test]
    fn the_expanded_why_shows_the_armed_command() {
        let mut app = pkg_app();
        app.toggle_why();
        assert!(render(&app, 80, 24).contains("R remove"));
        app.set_flash("press R again to run: sudo pacman -Rns firefox");
        let text = render(&app, 80, 24);
        assert!(text.contains("run: sudo pacman -Rns firefox"), "{text}");
    }

    #[test]
    fn why_pane_shows_live_verdict_for_the_cursor_row() {
        let mut app = pkg_app();
        // cursor row 0 = firefox (size-sorted) → explicit, nothing requires it.
        let text = render(&app, 110, 20);
        assert!(text.contains("firefox  1"), "pane header missing:\n{text}");
        assert!(text.contains("likely safe"), "{text}");
        assert!(text.contains("[confirmed]"), "{text}");

        app.on_next(); // glibc — needed by bash + firefox
        let text = render(&app, 110, 20);
        assert!(text.contains("glibc  1"), "pane must follow:\n{text}");
        assert!(text.contains("is a dependency"), "{text}");
        assert!(text.contains("bash, firefox"), "{text}");
    }

    #[test]
    fn why_pane_shows_when_the_package_arrived() {
        let mut app = pkg_app();
        app.set_history(
            "\
[2026-05-29T10:00:00+0530] [ALPM] transaction started
[2026-05-29T10:00:01+0530] [ALPM] installed firefox (1.0-1)
[2026-05-29T10:00:02+0530] [ALPM] transaction completed
",
        );
        let text = render(&app, 110, 20);
        assert!(text.contains("history"), "history row missing:\n{text}");
        assert!(text.contains("2026-05-29"), "install date missing:\n{text}");
    }

    #[test]
    fn why_pane_omits_history_the_log_does_not_have() {
        // Nothing seeded — the pane says nothing rather than guessing.
        let app = pkg_app();
        let text = render(&app, 110, 20);
        assert!(!text.contains("history"), "history claimed:\n{text}");
    }

    #[test]
    fn why_pane_draws_the_dependency_chain_with_labels() {
        let mut s = scan_with(Vec::new());
        s.packages = vec![
            rich_pkg("bash", InstallReason::Explicit, None, &["readline"]),
            rich_pkg("readline", InstallReason::Dependency, None, &["glibc"]),
            rich_pkg("glibc", InstallReason::Dependency, None, &[]),
        ];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_packages();
        app.pkg_move(1); // glibc (name-sorted: bash, glibc, readline)
        let text = render(&app, 100, 22);
        assert!(text.contains("glibc  1"), "pane header missing:\n{text}");
        assert!(text.contains("chain"), "chain section missing:\n{text}");
        // Confirmed links go unmarked; the verdict carries the label.
        assert!(text.contains("`- readline"), "edge missing:\n{text}");
        assert!(text.contains("`- bash"), "nested edge missing:\n{text}");
        assert!(!text.contains("readline [confirmed]"), "{text}");
    }

    #[test]
    fn why_pane_labels_flatpak_runtime_edges_inferred() {
        let mut s = scan_with(Vec::new());
        let mut app_pkg = pkg("org.x.App", SourceId::flatpak());
        app_pkg.depends_on = vec!["org.gnome.Platform".to_string()];
        let mut runtime = pkg("org.gnome.Platform", SourceId::flatpak());
        runtime.runtime = true;
        s.packages = vec![app_pkg, runtime];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.on_next(); // select the flatpak-user source
        app.open_packages();
        // name-sorted: org.gnome.Platform is row 0. Wide enough that the
        // pane does not wrap the label being asserted.
        let text = render(&app, 130, 22);
        assert!(
            text.contains("org.gnome.Platform  1"),
            "pane header missing:\n{text}"
        );
        assert!(text.contains("flatpak runtime"), "{text}");
        assert!(
            text.contains("org.x.App [inferred]"),
            "inferred edge label missing:\n{text}"
        );
        assert!(text.contains("is a dependency"), "{text}");
        assert!(text.contains("[inferred]"), "{text}");
    }

    #[test]
    fn why_pane_calls_a_flatpak_app_self_contained() {
        let mut s = scan_with(Vec::new());
        let mut app_pkg = pkg("org.x.App", SourceId::flatpak());
        app_pkg.depends_on = vec!["org.gnome.Platform".to_string()];
        let mut runtime = pkg("org.gnome.Platform", SourceId::flatpak());
        runtime.runtime = true;
        s.packages = vec![app_pkg, runtime];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.on_next(); // select the flatpak-user source
        app.open_packages();
        app.pkg_move(1); // app follows the runtime in name order
        let text = render(&app, 100, 22);
        assert!(
            text.contains("org.x.App  1"),
            "pane header missing:\n{text}"
        );
        assert!(text.contains("self-contained"), "{text}");
        assert!(text.contains("| unused"), "{text}");
        assert!(text.contains("likely safe"), "{text}");
        assert!(text.contains("[confirmed]"), "{text}");
    }

    #[test]
    fn empty_filter_result_says_how_to_recover() {
        let mut app = pkg_app();
        app.start_filter();
        app.filter_push('z');
        app.filter_push('z');
        let text = render(&app, 78, 18);
        assert!(text.contains("no matches"), "{text}");
        assert!(text.contains("0 of 3"), "{text}");
    }

    // --- overlap screen ---
    fn overlap_scan() -> crate::model::ScanResult {
        let mut s = scan_with(Vec::new());
        let mut native = rich_pkg("firefox", InstallReason::Explicit, None, &[]);
        native.version = "128.0-1".to_string();
        let mut flat = pkg("org.mozilla.firefox", SourceId::flatpak());
        flat.description = Some("Firefox".to_string());
        flat.version = "128.0".to_string();
        s.packages = vec![native, flat];
        s
    }

    #[test]
    fn overlap_screen_lists_candidates_with_the_tradeoff_pane() {
        let mut s = overlap_scan();
        s.flatpak_profile_sizes
            .insert("org.mozilla.firefox".to_string(), 52_428_800);
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_overlaps();
        let text = render(&app, 100, 26);
        assert!(text.contains("overlaps (1)"), "title missing:\n{text}");
        assert!(text.contains("Firefox"), "{text}");
        assert!(text.contains("128.0-1"), "native version missing:\n{text}");
        assert!(text.contains("confirmed"), "confidence missing:\n{text}");
        assert!(text.contains("known map"), "match method missing:\n{text}");
        assert!(text.contains("tradeoff"), "{text}");
        assert!(text.contains("sandboxing"), "{text}");
        assert!(text.contains("pacman (rolling)"), "{text}");
        assert!(
            text.contains("~/.var/app/org.mozilla.firefox (50.00 MiB)"),
            "profile path/size missing:\n{text}"
        );
        assert!(
            text.contains("native - explicitly installed"),
            "primary heuristic missing:\n{text}"
        );
        assert!(text.contains("enter shows the migration report"), "{text}");
        assert!(text.contains("esc back"), "{text}");
    }

    #[test]
    fn migrate_pane_replaces_the_tradeoff_on_enter() {
        let mut s = overlap_scan();
        s.profile_dir_sizes
            .insert("~/.mozilla".to_string(), 1_200_000_000);
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.toggle_why();
        let text = render(&app, 110, 26);
        // Explicit native + unknown flatpak → primary native → to-native.
        assert!(
            text.contains("migrate Firefox -> native [confirmed]"),
            "pane title missing:\n{text}"
        );
        assert!(text.contains("(not present)"), "{text}");
        assert!(
            text.contains("-> ~/.mozilla  (exists, 1.12 GiB)"),
            "target annotation missing:\n{text}"
        );
        assert!(text.contains("! close Firefox everywhere"), "{text}");
        assert!(
            text.contains("! copying by hand? back up both sides"),
            "{text}"
        );
        assert!(
            !text.contains("sandboxing"),
            "tradeoff must be gone:\n{text}"
        );
        assert!(text.contains("d flip direction"), "footer keys:\n{text}");
        assert!(text.contains("enter close"), "{text}");
    }

    #[test]
    fn migrate_pane_flips_direction_on_d() {
        let mut s = overlap_scan();
        s.profile_dir_sizes
            .insert("~/.mozilla".to_string(), 1_200_000_000);
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.toggle_why();
        app.flip_migrate_direction();
        let text = render(&app, 110, 26);
        assert!(
            text.contains("migrate Firefox -> flatpak [confirmed]"),
            "{text}"
        );
        assert!(text.contains("~/.mozilla  1.12 GiB"), "{text}");
        assert!(
            text.contains("-> ~/.var/app/org.mozilla.firefox/.mozilla"),
            "{text}"
        );
    }

    #[test]
    fn migrate_footer_offers_run_then_remove() {
        let mut s = overlap_scan();
        s.profile_dir_sizes
            .insert("~/.mozilla".to_string(), 1_200_000_000);
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.toggle_why();
        let text = render(&app, 110, 26);
        assert!(text.contains("x copy"), "{text}");
        assert!(text.contains("nothing deleted"), "{text}");
        assert!(!text.contains("R remove source"), "{text}");

        // A successful copy run arms R.
        app.stage_removal(Some(crate::tui::app::StagedRemoval {
            plan: crate::model::ActionPlan { steps: Vec::new() },
            backup: Some("/b".to_string()),
        }));
        app.start_exec(10, 40, ExecKind::Migrate);
        app.exec_finish(report());
        let report = app.take_exec_report().expect("report");
        app.finish_migration(&report);
        let text = render(&app, 110, 26);
        assert!(text.contains("R remove source"), "{text}");
        assert!(text.contains("esc keep it"), "{text}");
        assert!(text.contains("verify the target launched"), "{text}");
    }

    #[test]
    fn migrate_pane_without_data_says_nothing_to_migrate() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        app.toggle_why();
        let text = render(&app, 110, 26);
        assert!(text.contains("nothing to migrate"), "{text}");
    }

    #[test]
    fn overlap_screen_without_profile_says_none_found() {
        let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
        app.open_overlaps();
        let text = render(&app, 100, 26);
        assert!(text.contains("none found"), "{text}");
    }

    #[test]
    fn empty_overlap_screen_shows_the_way_back() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.open_overlaps();
        let text = render(&app, 90, 20);
        assert!(text.contains("No overlaps detected"), "{text}");
        assert!(text.contains("esc back"), "{text}");
    }

    #[test]
    fn the_key_list_names_the_overlap_screen() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.toggle_help();
        let text = render(&app, 160, 40);
        let words: Vec<&str> = text.split_whitespace().collect();
        assert!(words.windows(2).any(|w| w == ["o", "overlaps"]), "{text}");
    }

    /// The dashboard says the same thing `paclens status` does (P5): which
    /// capability the missing helper costs, and what restores it.
    #[test]
    fn dashboard_shows_a_helperless_aur_as_inactive() {
        use crate::providers::aur::HelperChoice;
        let mut s = scan_with(Vec::new());
        s.packages.push(pkg("tool", SourceId::aur()));
        s.packages.push(pkg("org.app", SourceId::flatpak()));
        s.aur_helper = HelperChoice::None;
        // The fixture already carries the aur row; this test only decides
        // whether it can run.
        for source in s.sources.iter_mut().filter(|s| s.id == SourceId::aur()) {
            source.available = false;
        }
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        // The row reads as inactive rather than broken: it lists AUR packages
        // perfectly well, it just cannot check them (2026-09-12). What is
        // missing, and the fix, is the note — which waits for the cursor.
        let text = render(&app, 110, 30);
        let row = source_row(&text, "aur");
        assert!(row.contains("no helper"), "row: {row:?}");
        assert!(
            !row.contains("not found"),
            "the source is not missing: {row:?}"
        );
        assert!(
            !text.contains("install paru/yay/pikaur"),
            "note must wait for the aur row to be selected:\n{text}"
        );

        select_aur(&mut app);
        let text = render(&app, 110, 30);
        assert!(
            text.contains("install paru/yay/pikaur"),
            "note missing once aur is selected:\n{text}"
        );
    }

    /// Walk the sources cursor to the aur row.
    fn select_aur(app: &mut App) {
        for _ in 0..app.rows().len() {
            if app.dash_source().map(|s| s.id.clone()) == Some(SourceId::aur()) {
                return;
            }
            app.on_next();
        }
        panic!("no aur row to select");
    }

    /// A stale pin is surfaced on the dashboard too, even though the source is
    /// working — silently using a helper other than the configured one is the
    /// unexplained behaviour design §2 rules out.
    #[test]
    fn dashboard_reports_a_stale_pin() {
        use crate::providers::aur::{AurHelper, HelperChoice};
        let mut s = scan_with(Vec::new());
        s.packages.push(pkg("tool", SourceId::aur()));
        s.packages.push(pkg("org.app", SourceId::flatpak()));
        s.aur_helper = HelperChoice::FellBack {
            configured: "yay".to_string(),
            to: AurHelper::Paru,
        };
        // The fixture already carries an aur row; a helper was found, so it
        // is available — degraded, not missing.
        for source in s.sources.iter_mut().filter(|s| s.id == SourceId::aur()) {
            source.available = true;
            source.last_scanned = Some(Utc::now());
        }
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        assert!(
            !render(&app, 110, 30).contains("no yay, using paru"),
            "a stale pin must not interrupt the pacman row"
        );

        select_aur(&mut app);
        let text = render(&app, 110, 30);
        assert!(text.contains("no yay, using paru"), "{text}");
    }

    /// The row is marked whatever the cursor is doing. The note is the
    /// explanation and stays behind the cursor; the marker is the reason you
    /// would move the cursor there at all.
    #[test]
    fn an_inactive_row_reads_as_present_not_missing() {
        // STATUS is twelve columns wide. "no cargo-update" needed seventeen
        // and came out clipped mid-word, so the row says what it can in the
        // width it has and the system pane carries the tool's name.
        let mut s = scan_with(Vec::new());
        s.packages.push(pkg("tool", SourceId::cargo()));
        s.packages.push(pkg("org.app", SourceId::flatpak()));
        s.sources.push(Source {
            id: SourceId::cargo(),
            kind: crate::model::SourceKind::Cargo,
            available: false,
            last_scanned: None,
            accurate_updates: false,
            scan_error: None,
        });
        let app = App::new(s, Theme::none(), AppOptions::test());
        let text = render(&app, 110, 30);
        let row = source_row(&text, "cargo");
        // Inactive, not broken: it lists crates, it just cannot check them.
        assert!(!row.contains(" ok"), "row: {row:?}");
        // The hollow glyph, not the filled one — the state has to read in a
        // terminal where grey and green look alike.
        let theme = Theme::none();
        assert!(
            row.contains(&format!("{} inventory", theme.glyphs.unavailable)),
            "inactive should wear the hollow glyph: {row:?}"
        );
        assert!(
            !row.contains(&format!("{} ok", theme.glyphs.available)),
            "inactive must not look identical to a working source: {row:?}"
        );
        assert!(!row.contains('!'), "marked as a problem:\n{row}");
        assert!(
            !row.contains("not found"),
            "the source is not missing: {row:?}"
        );
        // Nothing in the cell may run off the end of it.
        for word in ["not found", "ok"] {
            if let Some(at) = row.find(word) {
                assert!(row[at..].contains(word), "the reason is cut off: {row:?}");
            }
        }
    }

    #[test]
    fn the_pane_note_follows_whichever_source_is_selected() {
        // The note used to be the aur helper's alone; any degraded source
        // gets one now (#11).
        let mut s = scan_with(Vec::new());
        s.packages.push(pkg("tool", SourceId::cargo()));
        s.packages.push(pkg("org.app", SourceId::flatpak()));
        s.sources.push(Source {
            id: SourceId::cargo(),
            kind: crate::model::SourceKind::Cargo,
            available: false,
            last_scanned: None,
            accurate_updates: false,
            scan_error: None,
        });
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        // Move the cursor onto the cargo row.
        for _ in 0..app.rows().len() {
            if app.dash_source().is_some_and(|s| s.id == SourceId::cargo()) {
                break;
            }
            app.on_next();
        }
        let text = render(&app, 110, 30);
        assert!(
            text.contains("install cargo-update"),
            "the pane should explain the selected source:\n{text}"
        );
    }

    #[test]
    fn a_degraded_aur_row_is_marked_without_selecting_it() {
        use crate::providers::aur::{AurHelper, HelperChoice};
        let mut s = scan_with(Vec::new());
        s.packages.push(pkg("tool", SourceId::aur()));
        s.packages.push(pkg("org.app", SourceId::flatpak()));
        s.aur_helper = HelperChoice::FellBack {
            configured: "yay".to_string(),
            to: AurHelper::Paru,
        };
        // The fixture already carries the aur row; this test only decides
        // whether it can run.
        for source in s.sources.iter_mut().filter(|s| s.id == SourceId::aur()) {
            source.available = true;
            source.last_scanned = Some(Utc::now());
        }
        let app = App::new(s, Theme::none(), AppOptions::test());
        let text = render(&app, 110, 30);
        assert!(source_row(&text, "aur").contains("! ok"));
        // Not selected, so no explanation yet.
        assert!(!text.contains("no yay, using paru"), "{text}");
        // And a healthy source is untouched.
        assert!(!source_row(&text, "pacman").contains("ok"));
    }

    #[test]
    fn dashboard_at_80_columns_keeps_counts_and_new_versions_whole() {
        let mut scan = scan_with(vec![upd(
            "alsa-card-profiles",
            "1:1.6.8-1",
            "1:1.6.9-1",
            SourceId::pacman(),
        )]);
        scan.packages = (0..1950)
            .map(|i| pkg(&format!("pkg{i}"), SourceId::pacman()))
            .collect();
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        let text = render(&app, 80, 24);
        let row = source_row(&text, "pacman");
        assert!(row.contains("[x] pacman"), "toggle lost:\n{text}");
        assert!(row.contains("1950"), "installed count clipped:\n{text}");
        assert!(row.contains(" 1 "), "update count clipped:\n{text}");
        assert!(
            text.contains("alsa-card-profiles"),
            "package name clipped:\n{text}"
        );
        assert!(text.contains("1:1.6.9-1"), "new version clipped:\n{text}");
        assert!(
            !text.contains("1:1.6.8-1"),
            "old version took the new one's space:\n{text}"
        );
        app.toggle_selected();
        let text = render(&app, 80, 24);
        assert!(
            source_row(&text, "pacman").contains("[ ] pacman"),
            "off state lost:\n{text}"
        );
    }

    /// The dashboard table row for `name`.
    ///
    /// Anchored past the table header: other lines may name the source too.
    fn source_row<'a>(text: &'a str, name: &str) -> &'a str {
        text.lines()
            .skip_while(|l| !l.contains("Inst."))
            .find(|l| l.contains(&format!(" {name} ")))
            .unwrap_or_else(|| panic!("no {name} row in:\n{text}"))
    }

    /// Selecting a healthy source must not carry the aur note along with it —
    /// the note belongs to the row it describes.
    #[test]
    fn the_helper_note_follows_the_cursor_off_the_aur_row() {
        use crate::providers::aur::HelperChoice;
        let mut s = scan_with(Vec::new());
        s.packages.push(pkg("tool", SourceId::aur()));
        s.packages.push(pkg("org.app", SourceId::flatpak()));
        s.aur_helper = HelperChoice::None;
        // The fixture already carries the aur row; this test only decides
        // whether it can run.
        for source in s.sources.iter_mut().filter(|s| s.id == SourceId::aur()) {
            source.available = false;
        }
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        select_aur(&mut app);
        assert!(render(&app, 110, 30).contains("install paru/yay/pikaur"));

        app.on_prev();
        assert!(
            !render(&app, 110, 30).contains("install paru/yay/pikaur"),
            "note should be gone once another source is selected"
        );
    }

    /// On a healthy system the note is absent — it must not eat a row of the
    /// sources pane permanently.
    #[test]
    fn dashboard_prints_no_note_when_the_helper_is_fine() {
        let app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        let text = render(&app, 110, 30);
        assert!(!text.contains("aur:"), "unexpected note:\n{text}");
        assert!(!text.contains("no helper"), "{text}");
    }

    // --- cleanup screen ---

    /// The build-cache row and its suggestion name the helper actually in use.
    /// A yay user reading "paru build cache" would be looking at a figure
    /// attributed to a tool they do not have, and copying a command that would
    /// not run (design §3).
    #[test]
    fn cache_pane_names_the_helper_in_use_not_paru() {
        let mut s = scan_with(Vec::new());
        s.aur_helper =
            crate::providers::aur::HelperChoice::Detected(crate::providers::aur::AurHelper::Yay);
        s.cache_sizes.aur_cache_bytes = Some(9_000_000_000);
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 110, 24);
        assert!(text.contains("yay build cache"), "{text}");
        assert!(text.contains("yay -Sc --aur"), "{text}");
        assert!(
            !text.contains("paru"),
            "paru must not appear at all:\n{text}"
        );
    }

    /// No helper means no build-cache row and no clean suggestion — nothing to
    /// attribute, so nothing is claimed.
    #[test]
    fn cache_pane_omits_the_build_cache_without_a_helper() {
        let mut s = scan_with(Vec::new());
        s.aur_helper = crate::providers::aur::HelperChoice::None;
        s.cache_sizes.aur_cache_bytes = Some(9_000_000_000);
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 110, 24);
        assert!(!text.contains("build cache"), "{text}");
        assert!(!text.contains("-Sc"), "{text}");
    }

    #[test]
    fn cache_pane_shows_honest_reclaimable_and_paru_cache() {
        let mut s = scan_with(Vec::new());
        s.cache_sizes.pacman_cache_bytes = Some(11_000_000_000);
        s.cache_sizes.pacman_cache_reclaimable_bytes = Some(0);
        s.cache_sizes.aur_cache_bytes = Some(9_000_000_000);
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 110, 24);
        assert!(
            text.contains("(nothing to reclaim)"),
            "honesty note missing:\n{text}"
        );
        assert!(
            !text.contains("paccache -rk3"),
            "pointless suggestion must be hidden:\n{text}"
        );
        assert!(text.contains("paru build cache"), "{text}");
        assert!(text.contains("8.38 GiB"), "paru size missing:\n{text}");
        assert!(text.contains("paru -Sc --aur"), "{text}");

        // A real reclaimable number shows inline and keeps the suggestion.
        let mut s = scan_with(Vec::new());
        s.cache_sizes.pacman_cache_bytes = Some(11_000_000_000);
        s.cache_sizes.pacman_cache_reclaimable_bytes = Some(846_000_000);
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 110, 24);
        assert!(
            text.contains("(806.81 MiB reclaimable)"),
            "reclaimable missing:\n{text}"
        );
        assert!(text.contains("paccache -rk3"), "{text}");
        let small = render(&app, 80, 24);
        assert!(small.contains("p pacman cache"), "{small}");
        assert!(!text.contains("paru build cache"), "no paru row:\n{text}");
        assert!(!text.contains("paru -Sc --aur"), "{text}");
    }

    #[test]
    fn the_wheel_finds_its_pane_and_the_attention_pane_scrolls_to_its_end() {
        let mut scan = scan_with(Vec::new());
        scan.packages = vec![rich_pkg("lib", InstallReason::Dependency, Some(1), &[])];
        scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(1_000_000);
        scan.stale_processes = vec![crate::analyzer::services::StaleProcess {
            pid: 1,
            comm: "pipewire".into(),
            unit: Some("pipewire.service".into()),
            scope: Some(crate::analyzer::services::UnitScope::User),
            file: "/usr/lib/libc.so.6".into(),
        }];
        scan.sources.extend(
            (0..5)
                .map(|n| {
                    let mut src = scan.sources[0].clone();
                    src.id = SourceId(format!("extra{n}"));
                    src.last_scanned = None;
                    src
                })
                .collect::<Vec<_>>(),
        );
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.set_db_lock(crate::analyzer::dblock::DbLock::Unknown);
        let area = Rect::new(0, 0, 80, 16);
        let [sources, attention, updates, _] = panes_on_screen(area, &app).unwrap();
        let at = |r: Rect| dash_pane_at(area, &app, r.x + 1, r.y + 1);
        assert_eq!(at(sources), Some(DashPane::Sources));
        assert_eq!(at(attention), Some(DashPane::Attention));
        assert_eq!(at(updates), Some(DashPane::Updates));
        app.open_packages();
        assert_eq!(dash_pane_at(area, &app, 5, 5), None, "another screen");
        app.back_packages();

        let limit = attention_limit(area, &app);
        let text = render(&app, area.width, area.height);
        assert!(
            limit > 0 && text.contains(&format!("v {limit} more")),
            "{text}"
        );
        assert!(!text.contains("reclaimable"), "{text}");
        app.wheel(Some(DashPane::Attention), 1);
        app.wheel(Some(DashPane::Attention), 1);
        assert_eq!(app.dash_focus(), DashPane::Sources, "focus stays");
        app.attention_scroll = app.attention_scroll.min(limit);
        let text = render(&app, area.width, area.height);
        assert!(
            text.contains("reclaimable") && !text.contains(" more"),
            "{text}"
        );
    }

    #[test]
    fn restarting_services_starts_empty_and_shows_the_exact_command() {
        use crate::analyzer::{StaleUnit, services::UnitScope};
        let unit = |i: usize| StaleUnit {
            unit: format!("unit-number-{i}.service"),
            scope: UnitScope::User,
            processes: vec!["proc".into()],
            files: Vec::new(),
            session_critical: false,
        };
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        let view = RestartView::new((0..45).map(unit).collect(), vec!["me.service".into()], true);
        app.restart = Some(view);
        let area = Rect::new(0, 0, 80, 24);
        let text = render(&app, 80, 24);
        assert!(
            text.contains("nothing picked") && !text.contains("[x]"),
            "{text}"
        );
        assert!(text.contains("1 not offered: me.service"), "{text}");
        app.restart.as_mut().unwrap().move_by(1);
        app.restart.as_mut().unwrap().toggle();
        let text = render(&app, 80, 24);
        assert!(
            text.contains("user  systemctl --user restart -- unit-number-1.service"),
            "{text}"
        );
        assert!(restart_fits(area, &app));
        app.restart.as_mut().unwrap().move_by(99);
        let text = render(&app, 80, 24);
        assert!(text.contains("> [ ] system services"), "{text}");
        app.restart.as_mut().unwrap().toggle();
        let text = render(&app, 80, 24);
        assert!(
            text.contains("root  sudo -v") && text.contains("sudo checkservices -P"),
            "{text}"
        );
        // Everything: the commands do not fit, so enter must not run them.
        app.restart.as_mut().unwrap().toggle_all();
        assert!(!restart_fits(area, &app));
        assert!(render(&app, 80, 24).contains("enter blocked"));
        app.restart.as_mut().unwrap().toggle_all();
        assert!(app.restart.as_ref().unwrap().plan().is_empty());
    }

    #[test]
    fn orphan_sizes_leave_the_names_their_room() {
        for (bytes, size) in [(4_487_905, "4.28 MiB"), (1_061_977_784, "1012.78 MiB")] {
            let mut s = scan_with(Vec::new());
            let name = "appimagelauncher";
            s.packages = vec![rich_pkg(name, InstallReason::Dependency, Some(bytes), &[])];
            let mut app = App::new(s, Theme::none(), AppOptions::test());
            app.open_cleanup();
            let text = render(&app, 80, 24);
            assert!(text.contains(size), "{text}");
            assert!(size.len() > 10 || text.contains(name), "{text}");
        }
    }

    #[test]
    fn cleanup_screen_shows_orphans_cache_and_suggestions() {
        let mut s = scan_with(Vec::new());
        s.cache_sizes.pacman_cache_bytes = Some(7_600_000_000);
        let mut orphan = rich_pkg("leafdep", InstallReason::Dependency, Some(2_000_000), &[]);
        orphan.version = "1.0-1".to_string();
        let mut rt = pkg("org.kde.Platform", SourceId::flatpak());
        rt.runtime = true;
        rt.size_bytes = Some(457_000_000);
        s.packages = vec![orphan, rt];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 100, 24);
        assert!(text.contains("cleanup (1 orphans)"), "title:\n{text}");
        assert!(text.contains("leafdep"), "{text}");
        assert!(text.contains("1.91 MiB"), "orphan size missing:\n{text}");
        assert!(text.contains("pacman cache"), "{text}");
        assert!(text.contains("7.08 GiB"), "cache size missing:\n{text}");
        assert!(text.contains("unused runtimes"), "{text}");
        assert!(text.contains("435.83 MiB"), "runtime size missing:\n{text}");
        assert!(text.contains("paccache -rk3"), "{text}");
        assert!(text.contains("flatpak uninstall --unused"), "{text}");
        assert!(
            !text.contains("sudo pacman -Rns"),
            "bulk removal suggestion:\n{text}"
        );
        assert!(
            text.contains("review each orphan"),
            "review hint missing:\n{text}"
        );
        let small = render(&app, 80, 24);
        assert!(
            !small.contains("p pacman cache"),
            "the figure is unknown:\n{small}"
        );
        assert!(!small.contains("R remove"), "why is not open:\n{small}");

        // Enter swaps the right pane to the orphan's why report.
        app.toggle_why();
        let text = render(&app, 100, 24);
        assert!(text.contains("why - leafdep"), "why pane missing:\n{text}");
        assert!(text.contains("likely safe"), "{text}");
        assert!(
            !text.contains("paccache"),
            "cache pane still visible:\n{text}"
        );
    }

    #[test]
    fn checklist_orders_urgent_findings_before_housekeeping() {
        use crate::analyzer::{
            kernel::RunningKernel,
            pacfiles::{PacFile, PacFileKind},
            services::{StaleProcess, UnitScope},
        };
        let mut scan = scan_with(Vec::new());
        let mut kernel = pkg("linux-cachyos", SourceId::pacman());
        kernel.version = "7.2.3-1".into();
        scan.packages = vec![
            kernel,
            rich_pkg("leaf", InstallReason::Dependency, Some(1), &[]),
        ];
        scan.kernel = Some(RunningKernel {
            release: "7.2.2-1-cachyos".into(),
            modules_present: false,
            updated: Vec::new(),
        });
        scan.stale_processes.push(StaleProcess {
            pid: 2,
            comm: "demo".into(),
            unit: Some("demo.service".into()),
            scope: Some(UnitScope::User),
            file: "/usr/lib/example".into(),
        });
        scan.pacfiles.push(PacFile {
            path: "/etc/demo.pacnew".into(),
            kind: PacFileKind::Pacnew,
            modified_secs: None,
        });
        scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(4096);
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.open_cleanup();
        for word in [
            "Reboot required",
            "demo.service",
            "/etc/demo",
            "orphan candidates",
            "reclaimable",
        ] {
            let text = render(&app, 80, 24);
            assert!(
                text.lines().nth(1).unwrap().contains(word),
                "{word}: {text}"
            );
            app.next_finding();
        }
        app.back_cleanup();
        assert_eq!(app.screen(), Screen::Dashboard);
    }

    #[test]
    fn cleanup_does_not_claim_absent_checks_are_clean() {
        let mut app = App::new(ScanResult::empty(), Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 80, 24);
        for name in [
            "stale services",
            "config leftovers",
            "unused runtimes",
            "pacman cache",
            "reboot",
            "no repository",
            "orphans",
        ] {
            assert!(
                text.lines()
                    .any(|line| line.contains(name) && line.contains("unknown")),
                "{name}: {text}"
            );
        }
    }

    #[test]
    fn empty_cleanup_screen_celebrates() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 90, 20);
        assert!(text.contains("no orphan candidates"), "{text}");
        assert!(text.contains("esc back"), "{text}");
    }

    #[test]
    fn the_key_list_names_the_cleanup_screen() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.toggle_help();
        let text = render(&app, 160, 40);
        let words: Vec<&str> = text.split_whitespace().collect();
        assert!(words.windows(2).any(|w| w == ["c", "cleanup"]), "{text}");
    }

    #[test]
    fn failed_scan_is_not_a_green_zero_on_dashboard() {
        let mut scan = scan_with(vec![upd("app", "1", "2", SourceId::flatpak())]);
        scan.sources[0].scan_error = Some("checkupdates exited with code 1".to_string());
        let app = App::new(scan, Theme::none(), AppOptions::test());
        let text = render(&app, 100, 24);
        assert!(
            text.contains("scan failed")
                && text
                    .lines()
                    .any(|line| line.contains("scan failed") && line.matches('-').count() >= 2),
            "{text}"
        );
        assert!(
            text.contains("Scan failed, L for the log"),
            "pending pane:\n{text}"
        );
        assert!(
            !text.contains("pacman is up to date"),
            "false zero:\n{text}"
        );
    }

    /// A scan in flight with a *previous* scan behind it, so the estimate has
    /// a number to climb toward. `big` gives pacman a realistic package count.
    fn mid_scan_after(landed: &[SourceId], big: bool) -> App {
        let mut full = scan_with(vec![
            upd("linux", "6.9.1", "6.9.2", SourceId::pacman()),
            upd("timr-bin", "1", "2", SourceId::aur()),
        ]);
        full.packages = if big {
            (0..1840)
                .map(|i| pkg(&format!("pkg{i}"), SourceId::pacman()))
                .collect()
        } else {
            vec![
                pkg("linux", SourceId::pacman()),
                pkg("bash", SourceId::pacman()),
                pkg("org.gnome.Calculator", SourceId::flatpak()),
                pkg("timr-bin", SourceId::aur()),
            ]
        };
        let mut app = App::new(full.clone(), Theme::none(), AppOptions::test());
        let mut partial = full;
        for source in partial.sources.iter_mut() {
            source.last_scanned = landed.contains(&source.id).then(Utc::now);
        }
        partial.packages.retain(|p| landed.contains(&p.source_id));
        partial.updates.retain(|u| landed.contains(&u.source_id));
        app.replace_scan_partial(partial);
        app
    }

    fn mid_scan(landed: &[SourceId]) -> App {
        let mut s = scan_with(vec![upd("linux", "6.9.1", "6.9.2", SourceId::pacman())]);
        s.packages = vec![
            pkg("linux", SourceId::pacman()),
            pkg("bash", SourceId::pacman()),
            pkg("org.gnome.Calculator", SourceId::flatpak()),
        ];
        for source in s.sources.iter_mut() {
            source.last_scanned = landed.contains(&source.id).then(Utc::now);
        }
        s.packages.retain(|p| landed.contains(&p.source_id));
        s.updates.retain(|u| landed.contains(&u.source_id));
        let mut app = App::new(s.clone(), Theme::none(), AppOptions::test());
        app.replace_scan_partial(s);
        app
    }

    #[test]
    fn a_scanning_dashboard_never_claims_a_number_it_does_not_have() {
        let text = render(&mid_scan(&[]), 104, 20);
        assert!(
            !text.contains("up to date"),
            "claimed clean mid-scan:\n{text}"
        );
        assert!(
            !text.contains("nothing to run"),
            "claimed an empty plan mid-scan:\n{text}"
        );
        assert!(
            text.contains("checking for updates"),
            "the plan line must say it does not know yet:\n{text}"
        );
        // No placeholder in the count columns either — an empty cell, not a
        // dash that could be read as a value. (The cache size's own "—" is a
        // different question: that one is genuinely unknown and settled.)
        for row in text.lines().filter(|l| l.contains("* scanning")) {
            assert!(!row.contains('—'), "a dash sits in a count column:\n{row}");
        }
    }

    #[test]
    fn an_unfinished_row_says_scanning_and_marks_nothing() {
        // One word, in the column that exists for row state and that no width
        // ever drops. No punctuation on any number.
        let text = render(&mid_scan_after(&[], false), 88, 10);
        let row = text
            .lines()
            .find(|l| l.contains(" pacman"))
            .expect("pacman row");
        assert!(!row.contains('~'), "a number was marked:\n{row}");
        assert!(row.contains("scanning"), "row state:\n{row}");
    }

    #[test]
    fn a_row_says_what_its_lane_is_doing() {
        use crate::scanner::Phase;
        let status = |app: &App, width: u16, id: &str| {
            let text = render(app, width, 24);
            text.lines()
                .skip_while(|l| !l.contains("Inst."))
                .find(|l| l.contains(&format!(" {id} ")))
                .expect("row")
                .chars()
                .take(width as usize)
                .collect::<String>()
        };
        let mut app = mid_scan_after(&[], true);
        app.set_phase(SourceId::pacman(), Phase::Reading(812));
        app.set_phase(SourceId::flatpak(), Phase::Measuring(8, 23));
        let row = status(&app, 120, "pacman");
        assert!(row.contains("read 812/1840"), "{row}");
        let row = status(&app, 120, "flatpak");
        assert!(row.contains("sizes 8/23"), "{row}");
        // Too narrow for the whole number: the word alone, at every width.
        app.set_phase(SourceId::pacman(), Phase::Reading(1234));
        for width in 60..130 {
            let row = status(&app, width, "pacman");
            assert!(
                !row.contains("read") || row.contains("read 1234/1840"),
                "cut at {width}: {row}"
            );
        }
        // More than last time: the old total is wrong, so it goes.
        app.set_phase(SourceId::pacman(), Phase::Reading(1841));
        let row = status(&app, 120, "pacman");
        assert!(row.contains("read 1841 "), "{row}");
        app.set_phase(SourceId::pacman(), Phase::Checking);
        assert!(status(&app, 120, "pacman").contains("checking"));
        // With a time from the last scan it says about how long, and stops
        // saying it once this check takes longer.
        let mut timed = app.scan().clone();
        timed.check_ms = [("pacman".to_string(), 1600)].into();
        let mut app = App::new(timed.clone(), Theme::none(), AppOptions::test());
        app.set_scanning(true);
        app.set_phase(SourceId::pacman(), Phase::Checking);
        assert!(status(&app, 120, "pacman").contains("checking ~2s"));
        timed.check_ms = [("pacman".to_string(), 0)].into();
        let mut app = App::new(timed, Theme::none(), AppOptions::test());
        app.set_scanning(true);
        app.set_phase(SourceId::pacman(), Phase::Checking);
        let row = status(&app, 120, "pacman");
        assert!(row.contains("checking") && !row.contains('~'), "{row}");
        // A new scan starts without the last one's phases.
        app.set_scanning(true);
        assert!(status(&app, 120, "pacman").contains("scanning"));
    }

    #[test]
    fn half_an_answer_is_neither_shown_nor_added_up() {
        // The AUR's updates land before pacman's package list does, and every
        // later partial brings them again.
        let mut full = scan_with(vec![upd("timr-bin", "1", "2", SourceId::aur())]);
        full.packages = vec![pkg("timr-bin", SourceId::aur())];
        for source in full.sources.iter_mut() {
            source.available = true;
        }
        let mut partial = full.clone();
        partial.packages.clear();
        for source in partial.sources.iter_mut() {
            source.last_scanned = None;
        }
        let aur = |app: &App| {
            let row = app.rows().into_iter().find(|r| r.id == "aur").expect("row");
            (row.installed, row.updates)
        };
        let mut empty = partial.clone();
        empty.updates.clear();
        let mut app = App::new(empty, Theme::none(), AppOptions::test());
        for _ in 0..3 {
            app.replace_scan_partial(partial.clone());
            assert_eq!(aur(&app), (None, None), "first scan");
        }
        let mut app = App::new(full, Theme::none(), AppOptions::test());
        for _ in 0..3 {
            app.replace_scan_partial(partial.clone());
            assert_eq!(aur(&app), (Some(1), Some(1)), "the last scan's");
        }
    }

    #[test]
    fn a_lane_still_out_shows_an_estimate_and_the_one_that_landed_shows_truth() {
        let app = mid_scan_after(&[SourceId::pacman()], false);
        let rows = app.rows();

        let flatpak = rows.iter().find(|r| r.id == "flatpak").expect("row");
        assert!(flatpak.stale, "its lane is still out");
        assert!(
            flatpak.installed.is_some(),
            "and it has a previous number to climb toward"
        );

        let text = render(&app, 88, 10);
        let row = text
            .lines()
            .find(|l| l.contains(" flatpak"))
            .expect("flatpak row");
        assert!(row.contains("scanning"), "its lane is still out:\n{row}");

        // The source that did report reads as settled, with its real count.
        let pacman = rows.iter().find(|r| r.id == "pacman").expect("row");
        assert!(!pacman.stale, "this one reported");
        assert_eq!(pacman.installed, Some(2), "and shows what it found");
        let row = text
            .lines()
            .find(|l| l.contains(" pacman"))
            .expect("pacman row");
        assert!(!row.contains("scanning"), "and no longer waiting:\n{row}");
    }

    #[test]
    fn a_scan_that_dies_leaves_its_rows_saying_so() {
        // The bug: `fail` stopped the scan, every row went green, and last
        // scan's numbers sat there looking like this run's answer.
        let mut app = mid_scan_after(&[SourceId::pacman()], false);
        app.fail_scan();
        assert!(!app.is_scanning(), "the scan is over");

        let rows = app.rows();
        let reported = rows.iter().find(|r| r.id == "pacman").expect("row");
        assert!(!reported.stale, "this one did report before the failure");

        let never = rows.iter().find(|r| r.id == "flatpak").expect("row");
        assert!(never.stale, "this one never did, and still has not");

        let text = render(&app, 88, 10);
        let row = text
            .lines()
            .find(|l| l.contains(" flatpak"))
            .expect("flatpak row");
        assert!(
            row.contains("unchecked"),
            "a dead scan must not leave a green ok on old numbers:\n{row}"
        );
        assert!(!row.contains("ok"), "{row}");
    }

    #[test]
    fn a_cold_start_has_nothing_to_carry() {
        // No previous scan behind this one: `last` cannot invent a number.
        let mut app = App::new(
            crate::model::ScanResult::empty(),
            Theme::none(),
            AppOptions::test(),
        );
        let mut partial = scan_with(Vec::new());
        for source in partial.sources.iter_mut() {
            source.last_scanned = None;
        }
        partial.packages.clear();
        app.replace_scan_partial(partial);
        assert!(
            app.rows().iter().all(|r| r.installed.is_none() && !r.stale),
            "nothing was measured before, so nothing is shown"
        );
    }

    #[test]
    fn a_source_that_has_reported_shows_its_numbers_while_others_are_out() {
        let app = mid_scan(&[SourceId::pacman()]);
        let rows = app.rows();
        let pacman = rows.iter().find(|r| r.id == "pacman").expect("pacman row");
        assert_eq!(pacman.installed, Some(2), "its own lane is complete");
        assert_eq!(pacman.updates, Some(1));
        let flatpak = rows
            .iter()
            .find(|r| r.id == "flatpak")
            .expect("flatpak row");
        assert_eq!(flatpak.installed, None, "still out");
        assert_eq!(flatpak.updates, None);
        assert!(app.source_counted(&SourceId::pacman()));
        assert!(!app.source_counted(&SourceId::flatpak()));
        assert!(!app.scan_settled(), "the scan is still running");
    }

    #[test]
    fn a_settled_scan_shows_every_number_including_the_zeroes() {
        let app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        assert!(app.scan_settled());
        assert!(
            app.rows().iter().all(|r| r.installed.is_some()),
            "nothing is pending once the scan is done"
        );
    }

    // --- history screen (#8) ---

    const HISTORY_LOG: &str = "\
[2026-09-01T18:30:00+0530] [ALPM] transaction started
[2026-09-01T18:30:01+0530] [ALPM] upgraded zsh (5.9-1 -> 5.9-2)
[2026-09-03T22:01:00+0530] [ALPM] transaction started
[2026-09-03T22:01:01+0530] [ALPM] upgraded firefox (151.0.4-1 -> 151.0.5-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p1 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p2 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p3 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p4 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p5 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p6 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p7 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p8 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:03+0530] [ALPM] installed ttf-fira-code (2.0-1)
[2026-09-03T22:01:04+0530] [ALPM] removed obsolete-thing (1.0-1)
[2026-09-03T22:01:05+0530] [ALPM] transaction completed
";

    fn history_app() -> App {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.set_history(HISTORY_LOG);
        app.open_history();
        app
    }

    #[test]
    fn the_key_list_names_the_history_screen() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.toggle_help();
        let text = render(&app, 160, 40);
        let words: Vec<&str> = text.split_whitespace().collect();
        assert!(words.windows(2).any(|w| w == ["H", "history"]), "{text}");
    }

    #[test]
    fn history_lists_transactions_newest_first_with_their_counts() {
        let app = history_app();
        assert!(
            render(&app, 80, 24)
                .lines()
                .any(|l| l.trim_end_matches(['|', ' ', '│']).ends_with("pacman only"))
        );
        let text = render(&app, 130, 20);
        assert!(text.contains("2 runs"), "title count:\n{text}");
        assert!(text.contains("2026-09-03 22:01"), "{text}");
        assert!(text.contains("2026-09-01 18:30"), "{text}");
        assert!(text.contains("^9 +1 -1"), "removals must fit:\n{text}");
        assert!(
            text.contains("pacman only"),
            "the flatpak caveat belongs on screen:\n{text}"
        );
    }

    #[test]
    fn history_title_counts_runs_when_one_run_has_two_transactions() {
        let log = "[2026-09-07T19:57:50+0530] [ALPM] transaction started\n\
[2026-09-07T19:57:51+0530] [ALPM] upgraded vlc (1 -> 2)\n\
[2026-09-07T19:57:52+0530] [ALPM] transaction completed\n\
[2026-09-07T19:58:48+0530] [ALPM] transaction started\n\
[2026-09-07T19:58:49+0530] [ALPM] installed helper (1)\n\
[2026-09-07T19:58:50+0530] [ALPM] transaction completed\n";
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.set_history(log);
        app.open_history();
        let text = render(&app, 110, 24);
        assert!(text.contains("history (1 run)"), "{text}");
        assert!(text.contains("^1 +1"), "{text}");
    }

    #[test]
    fn the_detail_pane_groups_the_selection_with_removals_first() {
        let app = history_app();
        let text = render(&app, 100, 20);
        let removed = text.find("removed (1)").expect("removed group");
        let upgraded = text.find("upgraded (9)").expect("upgraded group");
        assert!(
            removed < upgraded,
            "a removal must not sit below the upgrades:\n{text}"
        );
        assert!(text.contains("obsolete-thing"), "{text}");
        assert!(text.contains("151.0.4-1"), "version delta missing:\n{text}");
    }

    #[test]
    fn the_detail_pane_follows_the_transaction_cursor() {
        let mut app = history_app();
        app.on_next();
        let text = render(&app, 100, 20);
        assert!(text.contains("zsh"), "second transaction:\n{text}");
        assert!(
            !text.contains("obsolete-thing"),
            "the first transaction leaked:\n{text}"
        );
    }

    #[test]
    fn a_taller_list_than_the_pane_scrolls_and_says_how_much_is_hidden() {
        let mut app = history_app();
        app.focus_right();
        // 14 detail rows (3 headings + 11 packages) in a shorter pane.
        let text = render(&app, 100, 16);
        assert!(text.contains("more"), "hidden-row marker missing:\n{text}");
        app.on_next();
        let scrolled = render(&app, 100, 16);
        assert!(
            !scrolled.contains("removed (1)"),
            "the first row should have scrolled off:\n{scrolled}"
        );
    }

    #[test]
    fn a_helper_run_is_one_row_and_says_what_it_grouped() {
        // paru installs each package it builds with its own `pacman -U`.
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.set_history(
            "\
[2026-09-07T20:01:51+0530] [ALPM] transaction started
[2026-09-07T20:01:52+0530] [ALPM] upgraded antigravity (2.11.0-1 -> 2.12.2-1)
[2026-09-07T20:01:52+0530] [ALPM] transaction completed
[2026-09-07T20:02:04+0530] [ALPM] transaction started
[2026-09-07T20:02:05+0530] [ALPM] upgraded pikaur (1.33.3-1 -> 1.34-1)
[2026-09-07T20:02:05+0530] [ALPM] transaction completed
[2026-09-07T20:03:28+0530] [ALPM] transaction started
[2026-09-07T20:03:29+0530] [ALPM] upgraded t3code-bin (0.0.38-1 -> 0.0.39-1)
[2026-09-07T20:03:29+0530] [ALPM] transaction completed
",
        );
        app.open_history();
        let text = render(&app, 110, 20);
        assert!(text.contains("^3"), "one row for the run:\n{text}");
        assert!(
            text.contains("3 transactions, ending 20:03"),
            "the grouping must say what it grouped:\n{text}"
        );
        assert!(text.contains("antigravity"), "{text}");
        assert!(text.contains("t3code-bin"), "{text}");
    }

    #[test]
    fn an_interrupted_transaction_leads_with_its_marker() {
        let mut app = history_app();
        app.on_next();
        let text = render(&app, 100, 20);
        assert!(
            text.contains("! did not complete"),
            "the marker must survive a narrow pane:\n{text}"
        );
    }

    #[test]
    fn an_unreadable_log_says_so_rather_than_drawing_an_empty_list() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.open_history(); // nothing seeded
        let text = render(&app, 100, 20);
        assert!(text.contains("nothing in the pacman log"), "{text}");
    }

    // --- inline exec console + log viewer ---
    #[test]
    fn dashboard_live_view_fits_small_screens_and_uses_ascii_without_color() {
        let mut app = pkg_app();
        app.back_packages();
        app.start_update(21, 76, &app.update_plan(), ExecKind::Update);
        let d = app.dashboard_mut().unwrap();
        d.status("0 running\n", vec![]);
        d.feed(b":: Starting full system upgrade...\r\n:: Retrieving packages...\r\n Total (1/4)  4 MiB  1 MiB/s 00:12 [---] 25%\r\n");
        for (width, height) in [(10, 5), (40, 10), (65, 15), (80, 24), (130, 44)] {
            let text = render(&app, width, height);
            assert!(text.is_ascii(), "{text}");
            if width >= 80 {
                assert!(
                    text.contains("25%")
                        && text.contains("F4 terminal")
                        && text.contains("Step")
                        && text.contains("pacman phases")
                        && source_row(&text, "pacman").contains("running"),
                    "{text}"
                );
            }
        }
    }

    /// paru gets Pac-Man too: what it is on, how far, and a glimpse of its
    /// output without curl's table. A source beside it gets a small one.
    #[test]
    fn a_tool_that_is_not_pacman_shows_its_step_and_bar() {
        use super::super::dashboard::Lane;
        for theme in [Theme::dark(), Theme::none()] {
            let mut app = App::new(scan_with(vec![]), theme, AppOptions::test());
            app.start_update(40, 126, &app.update_plan(), ExecKind::Update);
            let d = app.dashboard_mut().unwrap();
            let lane = |id: SourceId| Lane {
                name: id.to_string(),
                source_id: id,
                command: "tool".into(),
                pacman: false,
                start: None,
                result: None,
                last: String::new(),
                work: Default::default(),
            };
            d.lanes = vec![lane(SourceId::aur()), lane(SourceId::cargo())];
            let last = "    Building [=====>     ] 30/60: serde".to_string();
            d.status("0 running\n1 background\n", vec![(1, last)]);
            app.exec_feed(
                b"==> Making package: zen 1.13-1 (today)\r\n==> Retrieving sources...\r\n",
            );
            app.exec_feed(b"  % Total    % Received % Xferd  Average Speed\r\n");
            app.exec_feed(
                b"\r 49 57.21M  49 28.59M   0      0 28.07M      0   00:02   00:01   00:01 28.07M",
            );
            let text = render(&app, 130, 44);
            for want in [
                "zen 1.13-1   Download",
                " 49%  ",
                "28.59M / 57.21M   28.07M/s",
                "==> Retrieving sources...",
                "50%",
            ] {
                assert!(text.contains(want), "no {want}:\n{text}");
            }
            assert!(!text.contains("% Received"), "{text}");
            let pac = if app.theme.colored() {
                ['ᗧ', '●']
            } else {
                ['C', 'c']
            };
            let row = text.lines().find(|l| l.contains(" 49%  ")).unwrap();
            assert!(row.contains(pac), "{row}");
        }
    }

    #[test]
    fn a_meter_wider_than_the_terminal_still_moves() {
        let mut app = App::new(scan_with(vec![]), Theme::dark(), AppOptions::test());
        app.start_update(24, 60, &app.update_plan(), ExecKind::Update);
        let d = app.dashboard_mut().unwrap();
        d.lanes.truncate(1);
        d.lanes[0].pacman = false;
        d.status("0 running\n", vec![]);
        app.exec_feed(b"==> Making package: zen 1.13-1 (today)\r\n==> Retrieving sources...\r\n");
        for pct in [1, 2, 49] {
            let row = format!(
                "\r {pct:>2} 57.21M  {pct:>2} 28.59M   0      0 28.07M      0   00:02   00:01   00:01 28.07M"
            );
            app.exec_feed(row.as_bytes());
        }
        let text = render(&app, 80, 24);
        assert!(text.contains(" 49%  "), "{text}");
        assert!(!text.contains("00:02"), "{text}");
    }

    /// pacman is done, so its phases are, while the next tool runs.
    #[test]
    fn no_phase_stays_open_after_pacman() {
        let mut app = pkg_app();
        app.back_packages();
        app.start_update(40, 126, &app.update_plan(), ExecKind::Update);
        let d = app.dashboard_mut().unwrap();
        d.status("0 running\n", vec![]);
        d.feed(b":: Running post-transaction hooks...\r\n(1/2) Arming ConditionNeedsUpdate...\r\n");
        let hooks = |app: &App| {
            let text = render(app, 130, 44);
            text.lines()
                .find(|l| l.contains("Post-hooks "))
                .unwrap()
                .to_string()
        };
        assert!(!hooks(&app).contains("done"), "{}", hooks(&app));
        app.dashboard_mut().unwrap().status("0 0\n", vec![]);
        assert!(hooks(&app).contains("done"), "{}", hooks(&app));
    }

    /// sudo, pacman and any other tool ask in one place, in one way.
    #[test]
    fn a_wide_answer_wraps_by_columns() {
        let mut parser = vt100::Parser::new(5, 80, 0);
        parser.process("Name: 漢字漢字".as_bytes());
        let plan = crate::model::ActionPlan { steps: vec![] };
        let d = crate::tui::dashboard::Dashboard::new(&plan, &scan_with(vec![]), 80, None);
        let rows = question_rows(&Theme::none(), &d, parser.screen(), 11);
        assert!(rows.iter().all(|r| r.width() <= 11), "{rows:?}");
        let text: String = rows.iter().map(|r| r.to_string()).collect();
        assert_eq!(text.trim_end(), "Name: 漢字漢字");
    }

    #[test]
    fn every_question_is_asked_beside_the_sources() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut app = pkg_app();
        app.back_packages();
        app.start_update(21, 76, &app.update_plan(), ExecKind::Update);
        let quiet = || std::time::Instant::now() + crate::executor::full_auto::QUIET;
        let asked = |app: &App, who: &str, line: &str, enter: &str| {
            for (width, height) in [(65, 15), (80, 24), (130, 44)] {
                let text = render(app, width, height);
                assert!(text.contains(&format!("[{who}: input needed]")), "{text}");
                assert!(text.contains(line), "{text}");
                assert!(text.contains(&format!("enter {enter}")), "{text}");
                assert_eq!(text.contains("Inst."), width >= 78, "{text}");
            }
        };
        app.dashboard_mut().unwrap().prime = true;
        app.exec_feed(b"[sudo] password for me: ");
        assert!(!render(&app, 110, 30).contains("password for me:"));
        app.check_prompt(quiet());
        asked(&app, "sudo", "password for me:  ", "submit");
        let d = app.dashboard_mut().unwrap();
        for code in [KeyCode::Char('a'), KeyCode::Char('b'), KeyCode::Backspace] {
            d.count_hidden(KeyEvent::from(code));
        }
        asked(&app, "sudo", "password for me: *  ", "submit");
        let d = app.dashboard_mut().unwrap();
        d.count_hidden(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        asked(&app, "sudo", "password for me:  ", "submit");

        let plan = b"\r\n:: Starting full system upgrade...\r\nPackage (1)  Old Version  New Version  Net Change  Download Size\r\nextra/one 1 2 0.10 MiB 3.50 MiB\r\n:: Proceed with installation? [Y/n] ";
        let d = app.dashboard_mut().unwrap();
        d.prime = false;
        d.status("0 running\n", vec![]);
        d.feed(plan);
        app.exec_feed(plan);
        app.check_prompt(quiet());
        asked(&app, "pacman", ":: Proceed with installation? [Y/n]", "yes");
        assert!(render(&app, 130, 44).contains("3.50 MiB"));
        app.exec_feed(b"n");
        asked(&app, "pacman", "[Y/n] n", "submit");

        app.dashboard_mut().unwrap().status("0 0\n", vec![]);
        app.exec_feed(b"\r\n:: Remove make dependencies? [y/N]: ");
        app.check_prompt(quiet());
        for (width, height) in [(65, 15), (130, 44)] {
            let text = render(&app, width, height);
            assert!(text.contains("[input needed]"), "nobody's step: {text}");
            assert!(text.contains("dependencies? [y/N]:"), "{text}");
            assert!(text.contains("enter no"), "{text}");
        }
    }

    /// The last package must be reachable, big title or not.
    #[test]
    fn the_plan_scrolls_to_its_last_package() {
        let mut app = pkg_app();
        app.back_packages();
        app.start_update(40, 126, &app.update_plan(), ExecKind::Update);
        let mut plan = String::from(
            ":: Starting full system upgrade...\r\nPackage (60)  Old Version  New Version\r\n",
        );
        for i in 0..60 {
            plan += &format!("extra/pkg{i:02} 1 2 0 MiB\r\n");
        }
        plan += ":: Proceed with installation? [Y/n] ";
        let d = app.dashboard_mut().unwrap();
        d.status("0 running\n", vec![]);
        d.feed(plan.as_bytes());
        app.exec_feed(plan.as_bytes());
        app.check_prompt(std::time::Instant::now() + crate::executor::full_auto::QUIET);
        for theme in [Theme::none(), Theme::dark()] {
            app.theme = theme;
            for (width, height) in [(65, 15), (80, 24), (130, 44)] {
                let rows = plan_rows(Rect::new(0, 0, width, height), &app);
                let d = app.dashboard_mut().unwrap();
                d.offset = 0;
                d.scroll(500, rows);
                assert!(render(&app, width, height).contains("pkg59"));
                app.dashboard_mut().unwrap().scroll(-500, rows);
                assert!(render(&app, width, height).contains("pkg00"));
            }
        }
    }

    #[test]
    fn the_console_says_when_it_is_a_rebuild() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.start_exec(10, 40, ExecKind::Rebuild);
        let text = render(&app, 90, 20);
        assert!(text.contains("rebuilding"), "{text}");
        assert!(!text.contains("updating"), "{text}");
    }

    #[test]
    fn progress_follows_the_console_and_never_claims_done_while_running() {
        let mut app = pkg_app();
        app.back_packages();
        app.start_exec(21, 76, ExecKind::Update);
        app.exec_progress(2, 3);
        assert!(render(&app, 80, 24).contains("2/3 steps"));
        app.hide_exec();
        assert!(render(&app, 80, 24).contains("2/3 steps"));
        app.exec_progress(3, 3);
        assert!(!render(&app, 80, 24).contains(" steps"));
    }

    #[test]
    fn exec_console_renders_the_vt100_screen_and_swaps_footer_when_done() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        let (rows, cols) = exec_pty_size(90, 20);
        app.start_exec(rows, cols, ExecKind::Update);
        app.exec_feed(b"\x1b[1m:: sudo pacman -Syu\x1b[0m\r\n");
        for i in 0..40 {
            app.exec_feed(format!("downloading package {i}\r\n").as_bytes());
        }
        let text = render(&app, 90, 20);
        assert!(text.contains("updating"), "title missing:\n{text}");
        // The vt100 screen keeps only what a terminal would: the tail.
        assert!(
            text.contains("downloading package 39"),
            "not tailing:\n{text}"
        );
        assert!(
            !text.contains("downloading package 0\n"),
            "old lines should scroll away"
        );
        assert!(
            text.contains("pass through"),
            "running footer missing:\n{text}"
        );

        app.exec_finish(crate::executor::ExecutionReport {
            steps: Vec::new(),
            log_path: PathBuf::from("/tmp/x.log"),
        });
        let text = render(&app, 90, 20);
        assert!(text.contains("update finished"), "{text}");
        assert!(text.contains("back to the dashboard"), "{text}");
    }

    #[test]
    fn exec_console_honors_carriage_return_progress_lines() {
        // pacman redraws progress with bare \r — a real terminal overwrites
        // the line, and so must the console.
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        app.start_exec(10, 40, ExecKind::Update);
        app.exec_feed(b"progress:  10%\rprogress: 100%\r\n");
        let text = render(&app, 60, 14);
        assert!(text.contains("progress: 100%"), "{text}");
        assert!(
            !text.contains("10%"),
            "stale progress not overwritten:\n{text}"
        );
    }

    #[test]
    fn exec_pty_size_mirrors_the_console_layout() {
        assert_eq!(exec_pty_size(90, 20), (17, 86));
        // Degenerate terminals clamp instead of underflowing.
        assert_eq!(exec_pty_size(4, 2), (2, 20));
    }

    #[test]
    fn log_viewer_scrolls_and_shows_position() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        let text: String = (0..60)
            .map(|i| format!("[2026-07-06 INFO] line {i}\n"))
            .collect();
        app.open_log(text);
        let rendered = render(&app, 90, 20);
        assert!(rendered.contains("update log"), "{rendered}");
        assert!(
            rendered.contains("line 59"),
            "latest line missing:\n{rendered}"
        );
        assert!(
            !rendered.contains("line 0 "),
            "opened at oldest line:\n{rendered}"
        );

        app.log_scroll(-30);
        let rendered = render(&app, 90, 20);
        assert!(
            rendered.contains("line 20"),
            "did not scroll up:\n{rendered}"
        );
        assert!(rendered.contains("more"), "position missing:\n{rendered}");
    }

    /// The whole prompt can be read before it is copied: long lines go on in
    /// the next row, and the last row is reachable.
    #[test]
    fn the_ai_prompt_shows_every_character_it_would_copy() {
        let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
        let text = format!("{}END\n{}日本LAST", "x".repeat(200), "short\n".repeat(40));
        app.prompt = Some(crate::tui::app::PromptView {
            text: text.clone(),
            top: 0,
            copied: false,
        });
        assert_eq!(app.input_mode(), crate::tui::app::InputMode::Prompt);
        let area = Rect::new(0, 0, 80, 20);
        let (rows, limit) = prompt_rows(&text, area);
        assert_eq!(rows.concat(), text.replace('\n', ""));
        let shown = render(&app, 80, 20);
        assert!(
            shown.contains("nothing is sent") && shown.contains("END"),
            "{shown}"
        );
        assert!(
            shown.contains("y copy") && shown.contains("more"),
            "{shown}"
        );
        if let Some(view) = &mut app.prompt {
            (view.top, view.copied) = (limit, true);
        }
        let shown = render(&app, 80, 20);
        assert!(shown.contains("LAST"), "{shown}");
        assert!(
            shown.contains("paclens transcript --prompt | wl-copy"),
            "{shown}"
        );
    }

    // --- startup splash ---
    #[test]
    fn cold_start_scanning_draws_the_splash_with_a_spinner() {
        // Scanning + no sources yet = the splash owns the whole frame.
        let mut s = scan_with(Vec::new());
        s.sources.clear();
        s.packages.clear();
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.set_scanning(true);
        app.tick();
        let text = render(&app, 70, 12);
        assert!(text.contains("checking for updates"), "{text}");
        assert!(!text.contains("Inst."), "dashboard leaked in:\n{text}");
    }

    #[test]
    fn dashboard_scanning_line_carries_the_spinner_glyph() {
        let mut app = App::new(
            scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
            Theme::none(),
            AppOptions::test(),
        );
        app.set_scanning(true);
        let text = render(&app, 70, 14);
        // ASCII spinner frame 0 is "|".
        assert!(text.contains("| checking for updates"), "{text}");
    }
    #[test]
    fn empty_storage_has_no_detail_action() {
        let mut empty = scan_with(vec![]);
        empty.packages.clear();
        let mut app = App::new(empty, Theme::none(), AppOptions::test());
        app.open_storage();
        app.toggle_why();
        let text = render(&app, 76, 24);
        assert!(
            text.contains("No sizes recorded")
                && !text.contains("details")
                && !text.contains("select"),
            "{text}"
        );
        assert!(!app.storage_detail);
        app.back_storage();
        assert_eq!(app.screen(), Screen::Dashboard);
    }
    #[test]
    fn storage_at_eighty_columns_ranks_and_drills_down() {
        let mut a = pkg_app();
        a.open_storage();
        let text = render(&a, 80, 16);
        assert!(
            text.contains("228.88 MiB") && text.contains("###") && text.contains("unknown"),
            "{text}"
        );
        assert!(text.find("firefox").unwrap() < text.find("glibc").unwrap());
        a.on_next();
        a.toggle_why();
        let detail = render(&a, 80, 16);
        assert!(detail.contains("Inclusive estimate: 47.68 MiB"));
        assert!(
            text.contains("1 / 3") && detail.contains("2 / 3") && detail.contains("hide details"),
            "{detail}"
        );
        a.back_storage();
        assert!(!a.storage_detail);
        a.back_storage();
        assert_eq!(a.screen(), Screen::Dashboard);
    }
    #[test]
    fn storage_mixes_bytes_without_adding_reclaimable() {
        let mut s = pkg_scan();
        s.cache_sizes.pacman_cache_bytes = Some(300_000_000);
        s.cache_sizes.pacman_cache_reclaimable_bytes = Some(0);
        s.cache_sizes.aur_cache_bytes = Some(55_000_000);
        s.flatpak_profile_sizes
            .insert("org.test".into(), 80_000_000);
        let mut a = App::new(s, Theme::none(), AppOptions::test());
        a.open_storage();
        let text = render(&a, 80, 16);
        assert!(text.contains("pacman cache (0 B reclaimable)"), "{text}");
        assert_eq!(a.storage.len(), 6);
        assert!(a.storage[2].label.contains("org.test"));
        assert!(a.storage[3].label.contains("AUR"));
    }
    #[test]
    fn command_overlaps_show_external_winner_without_migration() {
        use crate::analyzer::shadows::{Copy, Shadow};
        let mut s = overlap_scan();
        s.shadows.push(Shadow {
            bin: "rg".into(),
            runs_dir: Some("/custom".into()),
            copies: [("pacman", "/usr/bin"), ("cargo", "/home/u/.cargo/bin")]
                .map(|(source, dir)| Copy {
                    source: source.into(),
                    dir: dir.into(),
                    package: None,
                    on_path: true,
                })
                .to_vec(),
        });
        let mut only = scan_with(vec![]);
        only.shadows = s.shadows.clone();
        let mut view = App::new(only, Theme::none(), AppOptions::test());
        let dash = render(&view, 80, 24);
        assert!(
            dash.contains("1 command [o]") && !dash.contains("overlaps"),
            "{dash}"
        );
        view.open_overlaps();
        let text = render(&view, 80, 24);
        assert!(
            text.contains("RUNS FIRST") && text.contains("COPIES") && text.contains("external"),
            "{text}"
        );
        let mut many = s.clone();
        many.shadows = vec![s.shadows[0].clone(); 73];
        let dash = render(&App::new(many, Theme::none(), AppOptions::test()), 80, 24);
        assert_eq!(dash.matches("duplicates").count(), 1, "{dash}");
        assert!(dash.contains("73 commands [o]"), "{dash}");
        let mut a = App::new(s, Theme::none(), AppOptions::test());
        a.open_overlaps();
        for _ in 0..a.overlaps().len() {
            a.on_next();
        }
        a.toggle_why();
        assert!(a.migration_report().is_none() && !a.is_migrate_open());
        let text = render(&a, 100, 22);
        assert!(
            text.contains("PATH winner: /custom/rg")
                && text.contains("cargo")
                && text.contains("/usr/bin/rg"),
            "{text}"
        );
        let mut s = a.scan().clone();
        s.shadows[0].runs_dir = Some("/usr/bin".into());
        a.replace_scan(s);
        assert!(render(&a, 100, 22).contains("PATH winner: pacman"));
    }
    #[test]
    fn settled_unchecked_aur_has_no_numbers() {
        let mut s = scan_with(vec![]);
        let aur = s
            .sources
            .iter_mut()
            .find(|s| s.id == SourceId::aur())
            .unwrap();
        aur.available = true;
        aur.last_scanned = None;
        let a = App::new(s, Theme::none(), AppOptions::test());
        let rows = a.rows();
        let row = rows.iter().find(|r| r.id == "aur").unwrap();
        assert_eq!((row.installed, row.updates), (None, None));
        let text = render(&a, 130, 30);
        assert!(
            text.contains("unchecked") && !text.contains("up to date"),
            "{text}"
        );
    }
    #[test]
    fn graphless_pane_hides_history_and_breakage_claims() {
        let mut s = pkg_scan();
        s.sources[0].kind = crate::model::SourceKind::Pipx;
        s.sources[0].id = SourceId::pipx();
        s.packages[0].source_id = SourceId::pipx();
        let mut a = App::new(s, Theme::none(), AppOptions::test());
        a.open_packages();
        let lines = why_pane_lines(
            &a.why_report().unwrap(),
            &a.theme,
            false,
            Some("unrelated".into()),
            78,
        );
        let text = lines.iter().map(ToString::to_string).collect::<String>();
        assert!(
            text.contains("reverse dependencies unavailable")
                && !text.contains("nothing")
                && !text.contains("unrelated"),
            "{text}"
        );
    }
    #[test]
    fn storage_shows_flatpak_branch_and_scope() {
        let mut s = scan_with(vec![]);
        let mut fp = pkg("org.test", SourceId::flatpak());
        fp.flatpak_ref = Some("org.test/x86_64/beta".into());
        fp.scope = Some(crate::model::FlatpakScope::User);
        s.packages = vec![fp];
        let mut a = App::new(s, Theme::none(), AppOptions::test());
        a.open_storage();
        a.toggle_why();
        let text = render(&a, 80, 16);
        assert!(text.contains("user org.test/x86_64/beta"), "{text}");
    }
}
