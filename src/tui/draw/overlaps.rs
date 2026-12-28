use super::*;

pub(super) fn draw_overlaps(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let overlaps = app.overlaps();
    let facts = match app.overlap_count() {
        0 => Vec::new(),
        n => vec![Span::styled(format!("{n} installed twice"), theme.primary)],
    };
    let (body, footer) = page(frame, area, theme, "overlaps", facts);

    if app.overlap_count() == 0 {
        let failed = app.scan().sources.iter().any(|s| s.scan_error.is_some());
        let (text, style) = match failed || !app.scan_settled() {
            true => ("None found, not every source was read", theme.dim),
            false => ("Nothing is installed twice", theme.success),
        };
        frame.render_widget(
            Paragraph::new(text)
                .style(style)
                .alignment(Alignment::Center),
            centered(body, body.width, 1),
        );
        let keys = keys_line(theme, &[("esc", "back"), ("q", "quit")]);
        frame.render_widget(Paragraph::new(keys), footer);
        return;
    }

    let rows = app.overlap_count() as u16 + 3;
    let chunks = Layout::vertical([
        Constraint::Length(rows.clamp(4, body.height.saturating_sub(11).max(4))),
        Constraint::Min(1),
    ])
    .split(body);

    let commands = overlaps.is_empty();
    let header = Row::new(vec![
        Cell::from("Name"),
        Cell::from(if commands {
            "Runs first"
        } else if app.scan().shadows.is_empty() {
            "Native"
        } else {
            "Native / runs"
        }),
        Cell::from(if commands {
            "Copies"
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
    let pane = focus_pane(theme, " Installs ", !app.is_migrate_open()).padding(Padding::ZERO);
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
                    " Copies · updater, package, version, location ",
                ))
                .wrap(ratatui::widgets::Wrap { trim: true }),
            chunks[1],
        );
        frame.render_widget(
            Paragraph::new(keys_line(
                theme,
                &[("j/k", "select"), ("esc", "back"), ("q", "quit")],
            )),
            footer,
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
        footer,
        theme,
        app.is_migrate_open(),
        app.is_removal_armed(),
    );
}

/// The design §9 tradeoff table for the selected overlap, plus the primary
/// heuristic and the flatpak profile path/size when one exists.
pub(super) fn render_tradeoff_pane(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    o: &crate::model::OverlapCandidate,
) {
    use crate::model::PrimaryHeuristic;
    let theme = &app.theme;
    let pane = subpane(theme, " Compared ");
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
pub(super) fn render_migrate_pane(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    report: &crate::model::MigrationReport,
) {
    use crate::model::PathKind;
    let theme = &app.theme;
    let g = theme.glyphs;
    let title = format!(
        " Migrate {} {} {} [{}] ",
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

pub(super) fn render_overlaps_footer(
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
                    ("enter", "migrate"),
                    ("esc", "back"),
                    ("q", "quit"),
                ],
            ),
            "",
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
