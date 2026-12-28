use super::*;

pub(super) fn draw_storage(frame: &mut Frame, area: Rect, app: &App) {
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

pub(super) fn draw_cleanup(frame: &mut Frame, area: Rect, app: &App) {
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

pub(super) fn inventory_checked(app: &App, id: crate::model::SourceId) -> bool {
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
pub(super) fn render_orphan_pane(frame: &mut Frame, area: Rect, app: &App) {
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
pub(super) fn render_cache_pane(frame: &mut Frame, area: Rect, app: &App) {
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
pub(super) fn render_cleanup_why_pane(frame: &mut Frame, area: Rect, app: &App) {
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
