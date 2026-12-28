use super::*;

pub(super) fn draw_dashboard(
    frame: &mut Frame,
    area: Rect,
    app: &App,
) -> Option<crate::model::ActionPlan> {
    let theme = &app.theme;
    let plan = app.update_plan();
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
        format!("{} selected", crate::format::count(n, "source"))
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
    if app.scan_settled() && app.armed.as_ref() == Some(&plan) {
        return draw_review(frame, area, app, &plan);
    }
    None
}

/// Keep home, mouse hit testing and the live table on the same grid. The lower
/// left pane takes the rows its text needs and Sources gets the rest.
pub(super) fn dash_panes(area: Rect, app: &App, live: bool) -> [Rect; 4] {
    let (body, footer) = page_areas(area, &app.theme);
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

pub(super) fn panes_on_screen(area: Rect, app: &App) -> Option<[Rect; 4]> {
    app.armed.is_none().then(|| dash_panes(area, app, false))
}

/// The pane at a column and row of the dashboard, for the wheel.
pub(in crate::tui) fn dash_pane_at(area: Rect, app: &App, x: u16, y: u16) -> Option<DashPane> {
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
pub(in crate::tui) fn attention_limit(area: Rect, app: &App) -> usize {
    panes_on_screen(area, app).map_or(0, |[_, pane, ..]| {
        let inner = subpane(&app.theme, "").inner(pane);
        attention_lines(app, inner.width)
            .len()
            .saturating_sub(inner.height.into())
    })
}

pub(super) fn draw_review(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    plan: &crate::model::ActionPlan,
) -> Option<crate::model::ActionPlan> {
    let theme = &app.theme;

    let key = app.review_key;
    let width = area.width.saturating_sub(4);
    // What the removal breaks comes with its command.
    let mut why = Vec::new();
    if key == "R"
        && app.is_removal_armed()
        && let Some(report) = app.removal_why()
    {
        why = wrap_lines(why_pane_lines(&report, theme, true, None, width), width);
        why.push(Line::default());
    }
    let room = Rect {
        width,
        height: area.height.saturating_sub(2 + why.len() as u16),
        ..area
    };
    let (mut lines, complete) = command_lines(room, app, plan);
    lines.splice(0..0, why);
    let title = match key {
        "u" if !app.aur_holds.is_empty() => {
            format!(" Review update · aur {} held ", app.aur_holds.len())
        }
        "u" => " Review update ".into(),
        "x" => " Review migration · backup before copy ".into(),
        "R" if app.is_removal_armed() => " Remove source · verify the target first ".into(),
        "R" => " Review removal ".into(),
        "b" => " Review rebuild ".into(),
        _ => " Review cache cleanup ".into(),
    };
    lines.push(Line::default());
    lines.push(if complete {
        keys_line(theme, &[(key, "run"), ("any other key", "cancels")])
    } else {
        keys_line(theme, &[("esc", "cancel")])
    });
    let width = lines
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .max(title.chars().count());
    let height = lines.len() + 2;
    let inner = popup(frame, area, theme, title, width as u16 + 4, height as u16);
    let complete = complete
        && lines.len() <= usize::from(inner.height)
        && lines.iter().all(|l| l.width() <= usize::from(inner.width));
    frame.render_widget(Paragraph::new(lines), inner);
    complete.then(|| plan.clone())
}

/// Reserve rows for the heading, breathing room and keys. Never let an
/// overflow, including wrapped shell commands, become a partial preview.
pub(in crate::tui) fn command_lines(
    area: Rect,
    app: &App,
    plan: &crate::model::ActionPlan,
) -> (Vec<Line<'static>>, bool) {
    use crate::executor::{effective_command, skip_reason, sudo::lock_after};
    use crate::format::display_command;
    use crate::tui::exec::{LOCK, PRIME, REFRESH};
    use unicode_width::UnicodeWidthStr;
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
        // Cut where the terminal draws: a sign of several characters is one.
        let whole = Span::raw(command);
        for sign in whole.styled_graphemes(Style::default()) {
            let width = sign.symbol.width();
            if used + width > area.width as usize {
                lines.push(Line::from(vec![
                    std::mem::take(&mut label),
                    Span::styled(std::mem::take(&mut line), body),
                ]));
                used = 0;
            }
            line.push_str(sign.symbol);
            used += width;
        }
        lines.push(Line::from(vec![label, Span::styled(line, body)]));
    };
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

/// The dashboard key hints in display order, each with a drop rank.
///
/// `u update` is rank 0 and never drops — running the update is what the
/// tool is for. `q quit` is next safest to keep, since a user who cannot find
/// the exit is stuck. `L log` goes first: it is the least urgent thing on the
/// screen and the log is reachable again from anywhere.
pub(super) fn dashboard_hints(arrows: &str) -> [(u8, KeyHint<'_>); 9] {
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
pub(super) fn dashboard_key_rows(
    theme: &Theme,
    width: usize,
    max_rows: usize,
) -> Vec<Line<'static>> {
    let g = theme.glyphs;
    let arrows = [g.up, g.down, g.left, g.right].concat();
    fit_hints(&dashboard_hints(&arrows), width, max_rows)
        .iter()
        .map(|row| keys_line(theme, row))
        .collect()
}

/// How much of the start of `new` is unchanged from `old`, in bytes, ending
/// where a version part does: `1.92.0` to `1.93.0` keeps `1.`.
pub(super) fn same_version_start(old: &str, new: &str) -> usize {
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
pub(super) const KV_LABEL: usize = 14;

/// The mirror row's value: the host after the lag when the whole of it fits
/// in `room` columns, never a cut one (#6).
pub(super) fn mirror_value(label: String, host: &str, room: usize) -> String {
    let long = format!("{label} · {host}");
    if long.chars().count() <= room {
        long
    } else {
        label
    }
}

/// System pane: cache size, orphans, overlaps, scan age — the analyzer's
/// dashboard debut (design §13 "dashboard enrichment").
pub(super) fn render_system_pane(frame: &mut Frame, area: Rect, app: &App) {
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

pub(super) fn attention_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let kv = |label: &str, value: String, style: Style| {
        Line::from(vec![
            Span::styled(format!("{:w$}", label, w = KV_LABEL), theme.dim),
            Span::styled(theme.glyphs.prose(value), style),
        ])
    };
    // The key that opens a finding, at the right edge of its row.
    let open = |found: &mut Vec<Line<'static>>, key: &'static str| {
        if let Some(line) = found.last_mut()
            && let Some(gap) = usize::from(width).checked_sub(line.width() + 1)
            && gap > 0
        {
            line.push_span(Span::raw(" ".repeat(gap)));
            line.push_span(Span::styled(key, theme.key));
        }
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
        found.push(kv(
            "duplicates",
            crate::format::count(commands, "command"),
            theme.primary,
        ));
        open(&mut found, "o");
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
            format!("{} to reopen", crate::format::count(apps, "app")),
            theme.dim,
        )),
        (services, _) => {
            found.push(kv("services", format!("{services} stale"), theme.accent));
            open(&mut found, "S");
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
        open(&mut found, "c");
    }
    let orphans = app.orphan_count();
    if orphans > 0 {
        found.push(kv("orphans", orphans.to_string(), theme.primary));
        open(&mut found, "c");
    }
    let (runtimes, bytes) = app.unused_runtime_summary();
    if runtimes > 0 {
        let value = format!("{runtimes} unused, {}", human_bytes(bytes));
        found.push(kv("runtimes", value, theme.primary));
        open(&mut found, "c");
    }
    let sizes = &app.scan().cache_sizes;
    if let Some(r) = sizes.pacman_cache_reclaimable_bytes.filter(|r| *r > 0) {
        let value = format!("{} to free", human_bytes(r));
        found.push(kv("pacman cache", value, theme.primary));
        open(&mut found, "c");
    }
    let overlaps = app.overlaps().len();
    if overlaps > 0 {
        found.push(kv("overlaps", overlaps.to_string(), theme.primary));
        open(&mut found, "o");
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
pub(super) fn version_spans(
    t: &Theme,
    name: &str,
    old: &str,
    new: &str,
    width: usize,
) -> Vec<Span<'static>> {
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
    spans.extend(changed_version(t, old, new));
    spans
}

/// The new version with the part that changed marked.
pub(super) fn changed_version(t: &Theme, old: &str, new: &str) -> Vec<Span<'static>> {
    if new.is_empty() {
        return vec![Span::styled("?", t.dim)];
    }
    let (same, changed) = new.split_at(same_version_start(old, new));
    vec![
        Span::styled(same.to_owned(), t.primary),
        Span::styled(changed.to_owned(), t.accent),
    ]
}

/// Pending-updates pane: grouped per source, capped per group.
pub(super) fn render_updates_pane(frame: &mut Frame, area: Rect, app: &App, beside_sources: bool) {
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

pub(super) fn summary_line(app: &App) -> Line<'static> {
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
        let mut line = Line::default();
        if app.whole() {
            let when = relative_time(app.scan().scanned_at);
            let last = format!("{updates} {update_word} {sep} last check {when} {sep} ");
            line.push_span(Span::styled(last, theme.dim));
        }
        line.push_span(Span::styled(
            format!(
                "{} checking for updates{}",
                app.spinner(),
                theme.glyphs.ellipsis
            ),
            theme.accent,
        ));
        line
    } else if app.check_failed() {
        Line::from(Span::styled(
            format!("{updates} {update_word} last time {sep} check failed, r to retry"),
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

pub(super) fn render_table(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    live: Option<&crate::tui::dashboard::Dashboard>,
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
