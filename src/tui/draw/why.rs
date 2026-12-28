use super::*;

pub(in crate::tui) fn expanded_why(app: &App, area: Rect) -> (Paragraph<'static>, u16) {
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

pub(super) fn render_report(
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
pub(super) fn why_pane_lines(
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
pub(super) fn why_history(app: &App, report: &crate::analyzer::WhyReport) -> Option<String> {
    match report {
        crate::analyzer::WhyReport::Found(p) if p.caps.dependency_graph => {
            app.package_history(&p.package)
        }
        _ => None,
    }
}
