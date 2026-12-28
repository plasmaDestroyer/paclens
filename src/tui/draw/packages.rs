use super::*;

/// What the title, two borders, the column headings, the footer, a filter and
/// the stacked preview leave for packages.
pub fn pkg_body_rows(app: &App, area: Rect) -> usize {
    let mut taken = title_rows(area, &app.theme) + 4 + u16::from(filter_shown(app));
    if area.width < SIDE_PANE_MIN_WIDTH {
        taken += STACKED_PANE;
    }
    usize::from(area.height.saturating_sub(taken))
}

/// Rows of the detail pane when it sits under the table.
const STACKED_PANE: u16 = 7;

fn filter_shown(app: &App) -> bool {
    app.is_filter_active() || !app.pkg_filter().is_empty()
}

fn package_facts(app: &App) -> Vec<Span<'static>> {
    let theme = &app.theme;
    let (explicit, _, runtimes, bytes) = app.pkg_summary();
    let total = crate::format::count(app.pkg_total(), "package");
    let mut facts = vec![Span::styled(total, theme.primary)];
    if !app.pkg_source_is_flatpak() {
        facts.push(Span::styled(format!("{explicit} explicit"), theme.dim));
    }
    if runtimes > 0 {
        facts.push(Span::styled(
            crate::format::count(runtimes, "runtime"),
            theme.dim,
        ));
    }
    if bytes > 0 {
        facts.push(Span::styled(human_bytes(bytes), theme.dim));
    }
    let sort = format!("by {}", app.pkg_sort().label());
    facts.push(Span::styled(sort, theme.dim));
    let aur = app.pkg_source() == Some(&crate::model::SourceId::aur());
    if aur && !app.aur_holds.is_empty() {
        let held = format!("{} held", app.aur_holds.len());
        facts.push(Span::styled(held, theme.accent));
    }
    facts
}

pub(super) fn draw_packages(frame: &mut Frame, area: Rect, app: &App) {
    let theme = &app.theme;
    let source = app.pkg_source().map(|s| s.to_string()).unwrap_or_default();
    let (body, footer) = page(frame, area, theme, &source, package_facts(app));
    if let Some(top) = app.why_scroll {
        let (text, limit) = expanded_why(app, area);
        frame.render_widget(text.scroll((top.min(limit), 0)), body);
        let keys = match app.flash() {
            Some(flash) => Line::styled(theme.glyphs.prose(flash.to_owned()), theme.accent),
            None => keys_line(
                theme,
                &[("j/k", "scroll"), ("R", "remove"), ("esc", "back")],
            ),
        };
        frame.render_widget(Paragraph::new(keys), footer);
        return;
    }
    let show_filter = filter_shown(app);
    let [main, filter] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(u16::from(show_filter)),
    ])
    .areas(body);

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
    if main.width >= SIDE_PANE_MIN_WIDTH {
        let geo = pkg_geometry(
            app,
            &rows,
            main.width.saturating_sub(4),
            true,
            app.pane_bias(),
        );
        let panes = Layout::horizontal([Constraint::Length(geo.table_w + 2), Constraint::Min(20)])
            .split(main);
        render_package_table(frame, panes[0], app, &geo, &rows, cursor);
        render_why_pane(frame, panes[1], app, selected);
    } else {
        let stack =
            Layout::vertical([Constraint::Min(3), Constraint::Length(STACKED_PANE)]).split(main);
        let geo = pkg_geometry(app, &rows, stack[0].width.saturating_sub(2), false, 0);
        render_package_table(frame, stack[0], app, &geo, &rows, cursor);
        render_why_pane(frame, stack[1], app, selected);
    }

    if show_filter {
        let shown = rows.iter().filter(|r| matches!(r, PkgRow::Pkg(_)));
        render_filter_line(frame, filter, app, shown.count());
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
        let mut hints = vec![
            (updown.as_str(), "move"),
            ("enter", "why"),
            ("/", "filter"),
            ("s", "sort"),
            ("[ ]", "pane"),
            ("esc", "back"),
            ("q", "quit"),
        ];
        if app.hold_candidate().is_some() {
            hints.insert(2, ("space", "hold"));
        }
        let rows = wrap_hints(&hints, usize::from(footer.width));
        keys_line(theme, rows.first().map(Vec::as_slice).unwrap_or_default())
    };
    frame.render_widget(Paragraph::new(line), footer);
}

/// Version + type + size (+ kind) plus the spacing between every column.
pub(super) fn fixed_columns_width(version_w: u16, kind_col: bool) -> u16 {
    version_w + 10 + 11 + if kind_col { 7 + 2 } else { 0 } + 2 * 4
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

/// `old → new` for a pending update when the column has room, else the new one.
fn version_cell(theme: &Theme, old: &str, new: Option<&str>, width: u16) -> Line<'static> {
    let Some(new) = new else {
        return Line::styled(old.to_owned(), theme.dim);
    };
    let both = old.chars().count() + new.chars().count() + 3 <= usize::from(width);
    let mut line = Line::default();
    if both {
        line.push_span(Span::styled(old.to_owned(), theme.dim));
    }
    let arrow = format!("{}{} ", if both { " " } else { "" }, theme.glyphs.arrow);
    line.push_span(Span::styled(arrow, theme.dim));
    line.spans.extend(changed_version(theme, old, new));
    line
}

/// The version column takes what its longest entry needs, where there is room.
fn version_column_width(app: &App, rows: &[PkgRow<'_>], available: u16) -> u16 {
    if available < 100 {
        return 12;
    }
    let longest = rows.iter().filter_map(|row| match row {
        PkgRow::Header(..) => None,
        PkgRow::Pkg(p) => Some(
            p.version.chars().count()
                + app
                    .pkg_update(&p.name)
                    .map_or(0, |new| new.chars().count() + 3),
        ),
    });
    longest.max().unwrap_or(0).clamp(12, 30) as u16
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
    pub(super) version_w: u16,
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
    let version_w = version_column_width(app, rows, available);
    let fixed =
        fixed_columns_width(version_w, kind_col) + app.theme.glyphs.pointer.chars().count() as u16;
    let narrow = fixed + 12 > if pane { available / 3 * 2 } else { available };
    if narrow {
        let table_w = if pane { available / 2 } else { available };
        return PkgGeometry {
            name_w: table_w.saturating_sub(12).max(12),
            table_w,
            version_w: 12,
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
        version_w,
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
        focus_pane(theme, " Packages ", app.preview_scroll.is_none()).padding(Padding::ZERO);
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
            cells.push(Cell::from("Kind"));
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
    // The widths describe the full list. Only format cells for the viewport,
    // including any group headers that scroll into it.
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
            } else if accent_pending && app.pkg_update(&p.name).is_some() {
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
            let version = version_cell(theme, &p.version, app.pkg_update(&p.name), geo.version_w);
            if narrow {
                // Version over reason: at this width the question is what you
                // have, not how it got here (#57).
                return Row::new(vec![Cell::from(name), Cell::from(version)]);
            }
            let size = match p.size_bytes {
                Some(b) => Span::styled(crate::format::human_bytes(b), theme.primary),
                None => Span::styled(theme.glyphs.dash, theme.dim),
            };
            let mut cells = vec![Cell::from(name), Cell::from(version)];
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
        let mut w = vec![
            Constraint::Length(name_w),
            Constraint::Length(geo.version_w),
        ];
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
            theme.accent.add_modifier(Modifier::BOLD)
        } else {
            theme.header
        };
        let mut titled = label.to_string();
        titled[..1].make_ascii_uppercase();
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
    let block = focus_pane(theme, " Why ", app.preview_scroll.is_some());
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(p) = selected else {
        frame.render_widget(Paragraph::new("no selection").style(theme.dim), inner);
        return;
    };
    let lines = package_lines(app, p, inner.width);
    render_report(
        frame,
        area,
        inner,
        theme,
        lines,
        app.preview_scroll.unwrap_or_default(),
    );
}

/// Everything about one package: what it is, then why it is here.
pub(super) fn package_lines(
    app: &App,
    p: &crate::model::Package,
    width: u16,
) -> Vec<Line<'static>> {
    let theme = &app.theme;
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
                "{} older in cache at scan time{}",
                d.downgrades.len(),
                match app.why_scroll {
                    None => " - enter for details",
                    Some(_) => "",
                }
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
        width,
    ));
    lines
}
