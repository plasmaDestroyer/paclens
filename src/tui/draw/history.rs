use super::*;

/// Runs on the left, the selected one's packages on the right. The
/// panes follow the cursor rather than a mode: moving down the list changes
/// what the right pane shows, and ←/→ (or Enter) hands j/k to the other pane
/// so a 300-package upgrade can be scrolled.
pub(super) fn draw_history(frame: &mut Frame, area: Rect, app: &App) {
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
pub(super) fn render_transaction_pane(frame: &mut Frame, area: Rect, app: &App) {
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
pub(super) fn render_transaction_detail(frame: &mut Frame, area: Rect, app: &App) {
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
