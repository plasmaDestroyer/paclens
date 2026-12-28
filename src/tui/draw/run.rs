use super::*;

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
pub(super) fn draw_exec(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    view: &crate::tui::app::ExecView,
) {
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

pub(super) fn draw_update(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    view: &crate::tui::app::ExecView,
    d: &crate::tui::dashboard::Dashboard,
) {
    use crate::executor::StepStatus;
    use crate::tui::dashboard::Focus;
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
            true => crate::tui::search::draw_steps(frame, table, t, d),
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
pub(super) fn work_area(area: Rect, app: &App) -> Rect {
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
pub(super) fn question_rows(
    t: &Theme,
    d: &crate::tui::dashboard::Dashboard,
    screen: &vt100::Screen,
    width: u16,
) -> Vec<Line<'static>> {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    let (row, col) = screen.cursor_position();
    let text = screen.contents_between(row, 0, row, col);
    let text = text.trim_end_matches('\n');
    let hidden = d.focus == crate::tui::dashboard::Focus::Password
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
pub(super) fn output_rows(screen: &vt100::Screen, command: &str) -> Vec<Line<'static>> {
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

pub(super) fn render_phases(
    frame: &mut Frame,
    area: Rect,
    t: &Theme,
    d: &crate::tui::dashboard::Dashboard,
) {
    use crate::update_view::model::{PhaseKind, PhaseState};
    let pane = subpane(t, " Pacman phases ");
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

pub(super) fn pacman_lines(
    app: &App,
    d: &crate::tui::dashboard::Dashboard,
    content: Rect,
) -> Vec<Line<'static>> {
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
pub(super) fn pac_bar(t: &Theme, pct: u8, still: bool, width: usize) -> Vec<Span<'static>> {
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
pub(super) fn meter(t: &Theme, pct: u8, still: bool, width: usize) -> Line<'static> {
    let label = format!("{pct:>3}%  ");
    let bar = pac_bar(t, pct, still, width.saturating_sub(label.len()));
    let mut line = Line::from(Span::styled(label, t.primary));
    line.extend(bar);
    line
}

/// A tool without a view of its own: what it is on, how far, what is done.
/// Empty until it says something `Work` can read.
pub(super) fn work_lines(
    t: &Theme,
    lane: &crate::tui::dashboard::Lane,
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

pub(super) fn phase_name(kind: crate::update_view::model::PhaseKind) -> &'static str {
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
pub(super) fn screen_lines(
    screen: &vt100::Screen,
    cursor: Option<(u16, u16)>,
) -> Vec<Line<'static>> {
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
pub(super) fn vt_style(cell: &vt100::Cell) -> Style {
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

/// How a source's steps are doing, the most urgent first.
pub(in crate::tui) fn step_word(
    theme: &Theme,
    d: &crate::tui::dashboard::Dashboard,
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
