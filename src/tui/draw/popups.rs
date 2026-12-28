use super::*;

pub(super) fn draw_picker(
    frame: &mut Frame,
    area: Rect,
    t: &Theme,
    picker: &crate::tui::theme::Picker,
) {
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

/// Every key, by screen — what the one-line footers have no room for.
pub(super) const HELP: &[(&str, &[(&str, &str)])] = &[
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

pub(super) fn draw_help(frame: &mut Frame, area: Rect, app: &App) {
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
pub(super) fn draw_auto_settings(frame: &mut Frame, area: Rect, app: &App) {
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
pub(super) fn draw_auto_warning(frame: &mut Frame, area: Rect, app: &App) {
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

/// The prompt as rows of the view, cut at the width, so that nothing `y`
/// copies is off the screen; and the last row it can start at.
pub(in crate::tui) fn prompt_rows(text: &str, area: Rect) -> (Vec<String>, u16) {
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
pub(super) fn restart_commands(app: &App, view: &RestartView, width: u16) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let plan = view.plan();
    if plan.is_empty() {
        return vec![Line::styled("nothing picked", theme.dim)];
    }
    let tool = app.privilege_tool();
    let mut lines = Vec::new();
    if crate::executor::sudo::worth_priming(&plan, tool) {
        let mut auth = format!("root  {} (authenticate)", crate::tui::exec::PRIME);
        if let Some(interval) = app.sudo_interval() {
            auth.push_str(&format!(
                "  {} every {}s",
                crate::tui::exec::REFRESH,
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
pub(super) const RESTART_CHROME: usize = 7;

/// Are all the commands on screen? Enter works only then.
pub(in crate::tui) fn restart_fits(area: Rect, app: &App) -> bool {
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        return false;
    }
    let inner = panel(&app.theme, "").inner(area);
    app.restart.as_ref().is_some_and(|view| {
        restart_commands(app, view, inner.width).len() + RESTART_CHROME <= inner.height.into()
    })
}

pub(super) fn draw_restart(frame: &mut Frame, area: Rect, app: &App, view: &RestartView) {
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
pub(super) fn draw_prompt(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    view: &crate::tui::app::PromptView,
) {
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
pub(super) fn draw_log(frame: &mut Frame, area: Rect, app: &App, view: &crate::tui::app::LogView) {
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
