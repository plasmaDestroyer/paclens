use super::*;

/// Rows above the panes. A tall window has room for the big title and air
/// around it, so a terminal that clips its first row clips nothing.
pub(in crate::tui) fn title_rows(area: Rect, theme: &Theme) -> u16 {
    if theme.colored() && area.width >= 78 && area.height >= 30 {
        4
    } else {
        1
    }
}

pub(super) const WORDMARK: [&str; 2] =
    ["█▀█ ▄▀█ █▀▀ █   █▀▀ █▄ █ █▀", "█▀▀ █▀█ █▄▄ █▄▄ ██▄ █ ▀█ ▄█"];

/// The name, and the one line worth reading beside it.
pub(in crate::tui) fn draw_title(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    news: Line<'static>,
) {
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

/// One styled key-hint line: the key bold, its label dim, dim bullets between.
pub(in crate::tui) fn keys_line(theme: &Theme, pairs: &[(&str, &str)]) -> Line<'static> {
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
pub(super) type KeyHint<'a> = (&'a str, &'a str);

/// Columns between two hints on a row — the spaces `keys_line` draws.
pub(super) const HINT_SEP: usize = 2;

/// Columns one hint occupies: key + space + label.
pub(super) fn hint_width((key, label): KeyHint<'_>) -> usize {
    key.chars().count() + 1 + label.chars().count()
}

/// Wrap hints across rows of `width` columns, preserving their order. A hint
/// wider than the pane on its own is skipped — there is nothing sensible to
/// render for it.
pub(super) fn wrap_hints<'a>(hints: &[KeyHint<'a>], width: usize) -> Vec<Vec<KeyHint<'a>>> {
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
pub(super) fn fit_hints<'a>(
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

/// A section heading with one column of padding.
pub(super) fn subpane(theme: &Theme, title: &'static str) -> Block<'static> {
    focus_pane(theme, title, false)
}

/// Run the selected row through both borders into the pane that is about it.
pub(in crate::tui) fn link_panes(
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

pub(in crate::tui) fn focus_pane(
    theme: &Theme,
    title: impl Into<String>,
    focused: bool,
) -> Block<'static> {
    let title = theme.glyphs.prose(title.into());
    Block::default()
        .borders(Borders::ALL)
        .border_set(theme.border_set)
        .border_style(if focused { theme.focus } else { theme.border })
        .title(Span::styled(
            if focused && !theme.colored() {
                format!("[{}]", title.trim())
            } else {
                title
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
pub(super) fn ratio_bar(
    style: Style,
    rest: Style,
    part: u64,
    whole: u64,
    width: usize,
) -> Vec<Span<'static>> {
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

/// How much a pane hides, on its bottom border.
pub(super) fn more_below(frame: &mut Frame, area: Rect, theme: &Theme, below: usize) {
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

/// The last row of `area`, one column in: key hints line up with the titles.
pub(in crate::tui) fn bottom_line(area: Rect) -> Rect {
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

pub(super) fn confidence_span(
    confidence: crate::model::Confidence,
    theme: &Theme,
) -> Span<'static> {
    use crate::model::Confidence;
    let style = match confidence {
        Confidence::Confirmed => theme.success,
        Confidence::Inferred => theme.accent,
        Confidence::Unknown => theme.error,
    };
    Span::styled(confidence.to_string(), style)
}

/// Lay out long prose once. The pager counts and paints these same rows.
/// Command previews already fit, so they never enter the wrapping path.
pub(in crate::tui) fn wrap_lines(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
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

pub(super) fn plural(n: u32) -> &'static str {
    if n == 1 { "" } else { "s" }
}

// ---------------------------------------------------------------------------
// Confirm modal
// ---------------------------------------------------------------------------

/// Center a `width` × `height` box inside `area`, clamped to fit.
pub(super) fn centered(area: Rect, width: u16, height: u16) -> Rect {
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
// Shared
// ---------------------------------------------------------------------------

/// A single document or dialog owns the focus.
pub(super) fn panel(theme: &Theme, title: impl Into<String>) -> Block<'static> {
    focus_pane(theme, title, true)
}

/// Every screen has the same three parts: title, body and key line. This is
/// the body and the key line.
pub(in crate::tui) fn page_areas(area: Rect, theme: &Theme) -> (Rect, Rect) {
    let [_, body, footer] = Layout::vertical([
        Constraint::Length(title_rows(area, theme)),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    (body, bottom_line(footer))
}

/// Draw the title of a screen: its name, then the facts about it.
pub(in crate::tui) fn page(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    name: &str,
    facts: Vec<Span<'static>>,
) -> (Rect, Rect) {
    let name = theme.glyphs.prose(name.to_owned());
    let mut line = Line::from(Span::styled(name, theme.title));
    if !facts.is_empty() {
        line.push_span(Span::raw("   "));
    }
    for (i, fact) in facts.into_iter().enumerate() {
        if i > 0 {
            let dot = format!(" {} ", theme.glyphs.bullet);
            line.push_span(Span::styled(dot, theme.dim));
        }
        line.push_span(fact);
    }
    draw_title(frame, area, theme, line);
    page_areas(area, theme)
}

/// A box over the screen it belongs to, which steps back but stays. Returns
/// the room inside.
pub(super) fn popup(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    title: impl Into<String>,
    width: u16,
    height: u16,
) -> Rect {
    if theme.colored() {
        let mut back = theme.primary.patch(theme.border);
        back = back.remove_modifier(Modifier::all());
        if theme.border.fg.is_none() {
            // The terminal's own colours: all there is to dim is the text.
            let plain = ratatui::style::Color::Reset;
            back = back.fg(plain).bg(plain).add_modifier(Modifier::DIM);
        }
        frame.buffer_mut().set_style(area, back);
    }
    let rect = centered(area, width, height);
    let block = panel(theme, title);
    let inner = block.inner(rect);
    frame.render_widget(ratatui::widgets::Clear, rect);
    frame.buffer_mut().set_style(rect, theme.primary);
    frame.render_widget(block, rect);
    inner
}

pub(super) fn render_too_small(frame: &mut Frame, area: Rect, app: &App) {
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
