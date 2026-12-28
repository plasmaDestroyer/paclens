use super::*;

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

pub(super) fn exclusion_note(app: &App) -> Option<String> {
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

pub(super) fn draw_packages(frame: &mut Frame, area: Rect, app: &App) {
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
pub(super) fn fixed_columns_width(kind_col: bool) -> u16 {
    12 + 10 + 11 + if kind_col { 7 + 2 } else { 0 } + 2 * 4
}

/// NAME takes what its longest entry needs, up to `cap`. Group headers
/// ("pending updates (12)") live in the NAME cell, so they set the floor too —
/// a header cut in half is worse than a wide column.
pub(super) fn name_column_width(rows: &[PkgRow<'_>], cap: u16) -> u16 {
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
pub(super) struct PkgGeometry {
    /// NAME absorbs whatever the fixed columns leave, so the table always
    /// fills its side and nothing sits dead against the divider.
    pub(super) name_w: u16,
    /// The pane takes whatever is left of the area.
    pub(super) table_w: u16,
    /// VERSION and SIZE do not fit; the table shows name and reason only.
    pub(super) narrow: bool,
}

/// `available` is the whole area the table and pane share. Stacked, the table
/// takes all of it; side by side, the table takes what its columns need and
/// the pane the rest, up to the pane's cap.
pub(super) fn pkg_geometry(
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
pub(super) fn render_package_table(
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

pub(super) fn render_filter_line(frame: &mut Frame, area: Rect, app: &App, shown: usize) {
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
pub(super) fn render_why_pane(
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
