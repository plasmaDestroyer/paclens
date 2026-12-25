//! The run model drawn as text (#81): the live region, the lines printed
//! once above it, the receipt or failure block, and the end line. Pure — no
//! terminal, no clock; the caller passes width, height and `now`.

use std::time::Duration;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::cli::style::Styles;
use crate::skin::{self, Mouth, Part};

use super::model::{Note, NoteKind, Outcome, Phase, PhaseKind, PhaseState, Run};
use super::screen_line::{ScreenEvent, classify_screen, is_prompt};

#[path = "lands.rs"]
mod lands;

/// `above` = lines to print permanently over the region; `region` = the
/// live lines, redrawn each frame; `cursor` = pacman waits for an answer, so
/// the cursor shows at the end of the region's last line, where it is typed.
#[derive(Debug, Default)]
pub struct Frame {
    pub above: Vec<String>,
    pub region: Vec<String>,
    pub cursor: bool,
}

/// How much is already in `above`: `run.lines` and `run.phases` by count,
/// unknown lines by line position in `run.lines`.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delivered {
    pub lines: usize,
    pub unknown: usize,
}

/// How one segment is painted, once it has been fitted to the width.
#[derive(Clone, Copy, PartialEq)]
enum Paint {
    Plain,
    Dim,
    Bold,
    Ok,
    /// Bold yellow: the running mark, the Pac-Man head.
    Warn,
    /// A repo's part of the download.
    Share,
}

type Seg = (Paint, String);

fn seg(p: Paint, t: impl Into<String>) -> Seg {
    (p, t.into())
}

fn paint(p: Paint, t: &str, s: &Styles) -> String {
    if t.is_empty() {
        return String::new();
    }
    match p {
        Paint::Plain => t.to_string(),
        Paint::Dim => s.dim(t),
        Paint::Bold => s.title(t),
        Paint::Ok => s.success(t),
        Paint::Warn => s.warn(t),
        Paint::Share => s.share(t),
    }
}

/// Fit plain segments into `width` columns, **then** style each one: a
/// styled string is never cut, so no reset code is ever lost.
fn line(segs: &[Seg], width: usize, s: &Styles) -> String {
    let mut out = String::new();
    let mut left = width;
    for (p, t) in segs {
        let w = visible_width(t);
        if w <= left {
            out += &paint(*p, t, s);
            left -= w;
        } else {
            // A segment that is already coloured (a bar) is never cut.
            if !t.contains('\u{1b}') {
                out += &paint(*p, &cut(t, left, s), s);
            }
            break;
        }
    }
    out
}

/// Columns `t` takes on screen, colour escapes left out.
fn visible_width(t: &str) -> usize {
    if !t.contains('\u{1b}') {
        return t.width();
    }
    let mut esc = false;
    t.chars()
        .filter(|&c| match (esc, c) {
            (false, '\u{1b}') => {
                esc = true;
                false
            }
            (true, c) => {
                esc = !c.is_ascii_alphabetic();
                false
            }
            (false, _) => true,
        })
        .map(|c| c.width().unwrap_or(0))
        .sum()
}

/// `t` cut to `w` columns, the last of them an ellipsis.
fn cut(t: &str, w: usize, s: &Styles) -> String {
    if t.width() <= w {
        return t.to_string();
    }
    let Some(room) = w.checked_sub(1) else {
        return String::new();
    };
    let mut out = String::new();
    let mut used = 0;
    for c in t.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > room {
            break;
        }
        used += cw;
        out.push(c);
    }
    out.push_str(if s.plain() { "~" } else { "…" });
    out
}

/// The Unicode glyph, or its ASCII stand-in on the plain path.
fn g(s: &Styles, uni: &'static str, ascii: &'static str) -> &'static str {
    if s.plain() { ascii } else { uni }
}

fn name(k: PhaseKind) -> &'static str {
    match k {
        PhaseKind::Sync => "sync",
        PhaseKind::Plan => "plan",
        PhaseKind::Download => "download",
        PhaseKind::Checks => "checks",
        PhaseKind::PreHooks => "pre-hooks",
        PhaseKind::Packages => "packages",
        PhaseKind::PostHooks => "post-hooks",
    }
}

fn took(started: Option<Duration>, ended: Option<Duration>, now: Duration) -> Option<Duration> {
    Some(ended.unwrap_or(now).saturating_sub(started?))
}

fn all_notes(run: &Run) -> impl Iterator<Item = &Note> {
    let hooks = run.pre_hooks.iter().chain(&run.post_hooks);
    run.notes.iter().chain(hooks.flat_map(|h| &h.notes))
}

/// Time since pacman's first phase began: the password prompt before it
/// is not pacman's time.
fn elapsed(run: &Run, now: Duration) -> Duration {
    // Before the first phase: nothing of pacman's has run yet.
    let Some(t0) = run.phases.iter().filter_map(|p| p.started).min() else {
        return Duration::ZERO;
    };
    run.ended.unwrap_or(now).saturating_sub(t0)
}

/// A braille spinner turning ten steps a second; `>` without colour.
fn spinner(now: Duration, s: &Styles) -> &'static str {
    const STEPS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    if !s.colored() {
        return ">";
    }
    STEPS[(now.as_millis() / 100 % 10) as usize]
}

/// `"53.7 MiB"` or `"939 KiB/s"` in bytes.
fn bytes(t: &str) -> Option<f64> {
    let mut it = t.split_whitespace();
    let n: f64 = it.next()?.parse().ok()?;
    let mul = match it.next()?.trim_end_matches("/s") {
        "B" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some(n * mul)
}

/// `53.7/155.5 MiB`: bytes so far over the planned size, both in the unit
/// that suits the total. Without a total, just the bytes.
fn size_pair(got: &str, total: Option<&str>) -> String {
    let Some(g) = bytes(got) else {
        return got.to_string();
    };
    let t = total.and_then(bytes);
    let top = t.unwrap_or(g);
    let (div, unit, dec) = if top >= 1024.0 * 1024.0 * 1024.0 {
        (1024.0 * 1024.0 * 1024.0, "GiB", 2)
    } else if top >= 1024.0 * 1024.0 {
        (1024.0 * 1024.0, "MiB", 1)
    } else {
        (1024.0, "KiB", 0)
    };
    match t {
        // Fixed halves, so a column of them lines up on the `/`.
        Some(t) => {
            let (a, b) = (format!("{:.dec$}", g / div), format!("{:.dec$}", t / div));
            format!("{a:>6}/{:<10}", format!("{b} {unit}"))
        }
        None => format!("{:.dec$} {unit}", g / div),
    }
}

/// Every rate in MiB/s, so the column reads down.
fn rate(t: &str) -> String {
    bytes(t).map_or_else(
        || t.to_string(),
        |b| format!("{:.2} MiB/s", b / (1024.0 * 1024.0)),
    )
}

/// pacman's `363.0 MiB 5.12 MiB/s 00:02:51` split into its three parts.
fn split_detail(d: &str) -> (String, String, String) {
    let t: Vec<&str> = d.split_whitespace().collect();
    let two = |i: usize| t.get(i..i + 2).map(|p| p.join(" ")).unwrap_or_default();
    (
        two(0),
        two(2),
        t.get(4).copied().unwrap_or_default().to_string(),
    )
}

/// pacman's time left, or `--:--` while nothing moves: at zero speed its
/// `00:00` would read "done now".
fn known_eta(rate: &str, eta: String) -> String {
    if bytes(rate) == Some(0.0) {
        "--:--".to_string()
    } else {
        eta
    }
}

/// Dbs pacman drew at 100% (or `is up to date`).
fn dbs_done(run: &Run) -> usize {
    run.dbs
        .iter()
        .filter(|d| run.db_live.get(*d).is_some_and(|l| l.0 >= 100))
        .count()
}

/// `52 queued  fwupd · obsidian · php · …`: the count first, then the names
/// that fit in `w` columns, `…` when some do not.
fn queued_row(names: &[&str], n: usize, w: usize, s: &Styles) -> String {
    let sep = format!(" {} ", s.bullet());
    let mut text = format!("{n} queued  ");
    if names.is_empty() {
        return text.trim_end().to_string();
    }
    let tail = format!("{sep}…");
    for (i, q) in names.iter().enumerate() {
        let add = if i == 0 {
            q.to_string()
        } else {
            format!("{sep}{q}")
        };
        // Names past the ones listed still wait: `…` closes the row.
        let last = i + 1 == names.len() && n == names.len();
        // Room for this name, and for `· …` after it unless it is the last.
        let need = add.width() + if last { 0 } else { tail.width() };
        if text.width() + need > w {
            text += if i == 0 { "…" } else { &tail };
            return text;
        }
        text += &add;
    }
    if n > names.len() {
        text += &tail;
    }
    text
}

/// `v` in `w` columns, cut where it agrees with `other` first: the front
/// both share, back to a component edge (`…8.2110-1` against `2026.8.2115-1`);
/// if that is not enough, the end. The first changed component stays in
/// view as long as anything does (`…155.0.8059…` keeps the 155).
fn cut_version(v: &str, other: Option<&str>, w: usize) -> String {
    if v.width() <= w {
        return v.to_string();
    }
    let same = other.map_or(0, |o| {
        let n = v.chars().zip(o.chars()).take_while(|(a, b)| a == b).count();
        v.char_indices()
            .take(n)
            .filter(|(_, c)| matches!(c, '.' | '-' | ':' | '+'))
            .map(|(i, c)| i + c.len_utf8())
            .last()
            .unwrap_or(0)
    });
    // The first change already in view when only the end is cut: cut
    // there, once. Else drop as much of the shared front as it takes.
    let differs = other.map_or(0, |o| {
        v.chars().zip(o.chars()).take_while(|(a, b)| a == b).count()
    });
    if differs + 2 < w {
        return cut_plain(v, w);
    }
    let over = v.width() + 1 - w;
    let drop = v
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(v.len()))
        .find(|&i| i >= over.min(same))
        .unwrap_or(0)
        .min(same);
    let rest = if drop > 0 {
        format!("…{}", &v[drop..])
    } else {
        v.to_string()
    };
    cut_plain(&rest, w)
}

/// `name` cut to `w` columns with an ellipsis, uncoloured (it is padded after).
fn cut_plain(name: &str, w: usize) -> String {
    if name.width() <= w {
        return name.to_string();
    }
    let mut out = String::new();
    for c in name.chars() {
        if out.width() + c.width().unwrap_or(0) >= w {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

/// `old → new` with the shared front dimmed and the changed part green:
/// `1.24.4-1 → 1.25.3-1` shows `1.` dim on both sides, `25.3-1` green.
fn version_diff(old: &str, new: &str) -> (Vec<Seg>, Vec<Seg>) {
    let same = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .count();
    // Back to the start of the component the first change is in.
    let cut = new
        .char_indices()
        .take(same)
        .filter(|(_, c)| matches!(c, '.' | '-' | ':' | '+'))
        .map(|(i, c)| i + c.len_utf8())
        .last()
        .unwrap_or(0);
    let (o1, o2) = old.split_at(cut.min(old.len()));
    let (n1, n2) = new.split_at(cut);
    (
        vec![seg(Paint::Dim, o1), seg(Paint::Plain, o2)],
        vec![seg(Paint::Dim, n1), seg(Paint::Ok, n2)],
    )
}

type Pkg = crate::update_view::model::Pkg;

/// Packages that share a name up to their last `-`, three or more in one
/// repo, written once: `linux-firmware-{amd,intel,nvidia}`. Every member is
/// still named; only the shared front is not repeated.
struct Family {
    prefix: String,
    members: Vec<String>,
    old: Option<String>,
    new: Option<String>,
    /// Their download sizes added up, when every member has one.
    size: Option<String>,
}

/// `list` split into single packages and families. `any`: fold every family;
/// otherwise only those whose members share both versions, which loses
/// nothing.
fn fold_families(list: &[&Pkg], any: bool) -> (Vec<Pkg>, Vec<Family>) {
    let key = |p: &Pkg| p.name.rfind('-').map(|i| p.name[..=i].to_string());
    let (mut singles, mut families) = (Vec::new(), Vec::<Family>::new());
    for p in list {
        let k = key(p);
        if families.iter().any(|f| Some(&f.prefix) == k.as_ref()) {
            continue;
        }
        let members: Vec<&&Pkg> = match &k {
            Some(k) => list.iter().filter(|q| key(q).as_ref() == Some(k)).collect(),
            None => Vec::new(),
        };
        let same = |f: &dyn Fn(&Pkg) -> &Option<String>| {
            let first = f(members.first()?);
            members
                .iter()
                .all(|m| f(m) == first)
                .then(|| first.clone())
                .flatten()
        };
        let shared = same(&|m| &m.old).is_some() && same(&|m| &m.new).is_some();
        match k {
            Some(prefix) if members.len() >= 3 && (any || shared) => {
                let sizes: Option<f64> = members
                    .iter()
                    .map(|m| m.download.as_deref().and_then(bytes))
                    .sum();
                families.push(Family {
                    members: members
                        .iter()
                        .map(|m| m.name[prefix.len()..].to_string())
                        .collect(),
                    old: same(&|m| &m.old),
                    new: same(&|m| &m.new),
                    size: sizes.map(|b| size_pair(&format!("{b} B"), None)),
                    prefix,
                });
            }
            _ => singles.push((*p).clone()),
        }
    }
    (singles, families)
}

/// One family as rows of at most `w` columns: the members wrapped at commas
/// under the `{`, the versions after them on the last row, or on a row of
/// their own when they do not fit.
fn family_rows(f: &Family, tail: Vec<Seg>, w: usize) -> Vec<Vec<Seg>> {
    let indent = f.prefix.width() + 1;
    let mut rows: Vec<Vec<Seg>> = Vec::new();
    let mut cur = vec![seg(Paint::Plain, f.prefix.clone()), seg(Paint::Dim, "{")];
    let mut used = indent;
    for (i, m) in f.members.iter().enumerate() {
        let end = if i + 1 == f.members.len() { "}" } else { "," };
        if used + m.width() + 1 > w && used > indent {
            rows.push(std::mem::take(&mut cur));
            cur.push(seg(Paint::Plain, " ".repeat(indent)));
            used = indent;
        }
        cur.push(seg(Paint::Plain, m.clone()));
        cur.push(seg(Paint::Dim, end));
        used += m.width() + 1;
    }
    let tw: usize = tail.iter().map(|(_, t)| t.width()).sum();
    if tw > 0 {
        if used + 2 + tw > w {
            rows.push(std::mem::take(&mut cur));
            cur.push(seg(Paint::Plain, " ".repeat(indent)));
        } else {
            cur.push(seg(Paint::Plain, "  "));
        }
        cur.extend(tail);
    }
    rows.push(cur);
    rows
}

/// How much of each package the plan shows: the richest form in which every
/// package fits wins.
#[derive(Clone, Copy, PartialEq)]
enum Detail {
    /// name, old → new, download size
    Full,
    /// name, old → new
    Versions,
    /// name, new version
    New,
    /// name only, whole
    Names,
    /// name only, the longest few cut: one more column
    TightNames,
}

/// The plan at `[Y/n]`: one summary line, then the packages grouped by the
/// repo they come from, each group under its own heading and spread over as
/// many columns as the width allows (20 packages in 2 columns: 10 and 10;
/// in 3: 7, 7, 6), read down then across. Versions line up across groups.
/// Families that share their versions are written once
/// (`linux-firmware-{amd,intel}`). When it does not fit in `max` rows,
/// detail goes before packages do: sizes, then old versions, then the other
/// families fold too, then versions, then the longest names are cut; past
/// that, "+N more".
fn compact_plan(run: &Run, w: usize, max: usize, s: &Styles) -> Vec<String> {
    let ladder = [
        (Detail::Full, false),
        (Detail::Versions, false),
        (Detail::New, false),
        (Detail::New, true),
        (Detail::Names, true),
        (Detail::TightNames, true),
    ];
    let mut out = Vec::new();
    for (detail, fold) in ladder {
        let (rows, all) = plan_rows(run, w, max, detail, fold, s);
        out = rows;
        if all {
            break;
        }
    }
    out
}

/// The unit that suits the figure: `1.19 GiB`, `36.9 MiB`, `12 KiB`
/// (pacman writes `0.01 MiB`).
fn tidy_size(v: &str) -> String {
    match bytes(v) {
        Some(b) => {
            let neg = if b < 0.0 { "-" } else { "" };
            format!("{neg}{}", size_pair(&format!("{} B", b.abs()), None))
        }
        None => v.to_string(),
    }
}

/// `n` entries over `k` columns, read down: each column's (start, length),
/// the first `n % k` one longer — 40 in 3 is 14, 13, 13.
fn split(n: usize, k: usize) -> Vec<(usize, usize)> {
    let k = k.max(1);
    let (q, rem) = (n / k, n % k);
    (0..k)
        .map(|c| (c * q + c.min(rem), q + usize::from(c < rem)))
        .collect()
}

/// The plan in one form; `true` when every package made it in.
fn plan_rows(
    run: &Run,
    w: usize,
    max: usize,
    detail: Detail,
    fold_any: bool,
    s: &Styles,
) -> (Vec<String>, bool) {
    let arrow = s.arrow();
    // Groups by repo, in name order.
    let mut groups: Vec<(&str, Vec<&Pkg>)> = Vec::new();
    for p in &run.packages {
        let repo = p.repo.as_deref().unwrap_or("packages");
        match groups.iter_mut().find(|g| g.0 == repo) {
            Some(g) => g.1.push(p),
            None => groups.push((repo, vec![p])),
        }
    }
    groups.sort_by(|a, b| a.0.cmp(b.0));
    let groups: Vec<(&str, usize, Vec<Pkg>, Vec<Family>)> = groups
        .into_iter()
        .map(|(repo, list)| {
            let (singles, families) = fold_families(&list, fold_any);
            (repo, list.len(), singles, families)
        })
        .collect();
    let pk: Vec<&Pkg> = groups.iter().flat_map(|g| &g.2).collect();
    // Sized to nine in ten entries, not the longest: one long version
    // (luajit's) would cost every column; the few longer ones end in `…`.
    let width = |f: &dyn Fn(&Pkg) -> usize, cap: usize| {
        let mut v: Vec<usize> = pk.iter().map(|p| f(p)).collect();
        v.sort_unstable();
        v.get(v.len().saturating_sub(1) * 9 / 10)
            .copied()
            .unwrap_or(0)
            .min(cap)
    };
    let names = matches!(detail, Detail::Names | Detail::TightNames);
    // Every name whole unless this is the last resort.
    let longest = pk.iter().map(|p| p.name.width()).max().unwrap_or(0);
    let name_w = match detail {
        Detail::TightNames => width(&|p| p.name.width(), 28),
        // Names alone: they get the room versions would have had.
        Detail::Names => longest.min(32),
        _ => longest.min(27),
    };
    let old_w = if matches!(detail, Detail::Full | Detail::Versions) {
        width(&|p| p.old.as_deref().map_or(0, |v| v.width()), 20)
    } else {
        0
    };
    let new_w = if names {
        0
    } else {
        width(&|p| p.new.as_deref().map_or(0, |v| v.width()), 20)
    };
    // Sizes are short; the widest one sets the column so they line up.
    let size_w = if detail == Detail::Full {
        pk.iter()
            .map(|p| p.download.as_deref().map_or(0, |v| tidy_size(v).width()))
            .max()
            .unwrap_or(0)
    } else {
        0
    };
    let cell = name_w
        + if old_w > 0 {
            1 + old_w + 2 + arrow.width()
        } else {
            0
        }
        + if new_w > 0 && old_w == 0 { 1 } else { 0 }
        + new_w
        + if size_w > 0 { 2 + size_w } else { 0 };
    let gap = if names { 2 } else { 3 };
    let cols = ((w + gap) / (cell + gap)).max(1);
    // Width the columns leave over goes to the names, then the versions,
    // so fewer are cut.
    let mut spare = ((w + gap) / cols).saturating_sub(gap + cell);
    let mut grow = |have: usize, most: usize| {
        let more = most.saturating_sub(have).min(spare);
        spare -= more;
        have + more
    };
    // ponytail: 16 holds every common version; a 27-column git build (luajit) is cut.
    let widest = |f: &dyn Fn(&Pkg) -> usize| pk.iter().map(|p| f(p)).max().unwrap_or(0).min(16);
    let name_w = grow(name_w, longest);
    let old_w = if old_w > 0 {
        grow(
            old_w,
            widest(&|p| p.old.as_deref().map_or(0, |v| v.width())),
        )
    } else {
        0
    };
    let new_w = if new_w > 0 {
        grow(
            new_w,
            widest(&|p| p.new.as_deref().map_or(0, |v| v.width())),
        )
    } else {
        0
    };

    // `pad`: in a column, so cut and padded to it; else (a family row)
    // whole.
    let versions = |old: &Option<String>,
                    new: &Option<String>,
                    pad: bool,
                    old_w: usize,
                    new_w: usize|
     -> Vec<Seg> {
        let mut segs = Vec::new();
        // Only what both versions share is cut, so the change stays.
        let fit = |v: &str, other: Option<&String>, w: usize| {
            if pad {
                cut_version(v, other.map(String::as_str), w)
            } else {
                v.to_string()
            }
        };
        let (o, n) = match (old, new) {
            (Some(o), Some(n)) => version_diff(&fit(o, Some(n), old_w), &fit(n, Some(o), new_w)),
            (None, Some(n)) => (vec![], vec![seg(Paint::Ok, fit(n, None, new_w))]),
            _ => (vec![], vec![]),
        };
        // Old versions not shown: the new one still lights only its change.
        let (o, n) = match (old, new) {
            (Some(ov), Some(nv)) if old_w == 0 => {
                (o, version_diff(ov, &fit(nv, Some(ov), new_w)).1)
            }
            _ => (o, n),
        };
        let nw: usize = n.iter().map(|(_, t)| t.width()).sum();
        if old_w > 0 {
            let ow: usize = o.iter().map(|(_, t)| t.width()).sum();
            if pad {
                segs.push(seg(Paint::Plain, " ".repeat(old_w.saturating_sub(ow))));
            }
            if !o.is_empty() {
                segs.extend(o);
                segs.push(seg(Paint::Dim, format!(" {arrow} ")));
            } else if pad {
                segs.push(seg(Paint::Plain, " ".repeat(2 + arrow.width())));
            }
        }
        segs.extend(n);
        if pad {
            segs.push(seg(Paint::Plain, " ".repeat(new_w.saturating_sub(nw))));
        }
        segs
    };
    // `cw`: this column's widths — name, old version, new version.
    let entry = |p: &Pkg, cw: [usize; 3]| -> Vec<Seg> {
        let [name_w, old_w, new_w] = cw;
        let name = cut_plain(&p.name, name_w);
        let mut segs = vec![seg(Paint::Plain, format!("{name:<name_w$}"))];
        if names {
            return segs;
        }
        segs.push(seg(Paint::Plain, " "));
        segs.extend(versions(&p.old, &p.new, true, old_w, new_w));
        if size_w > 0 {
            let d = p.download.as_deref().map(tidy_size).unwrap_or_default();
            segs.push(seg(Paint::Dim, format!("  {d:>size_w$}")));
        }
        segs
    };
    let family = |f: &Family| -> Vec<Vec<Seg>> {
        let mut tail = Vec::new();
        if !names {
            tail = versions(&f.old, &f.new, false, old_w, new_w);
            if size_w > 0
                && let Some(sz) = &f.size
            {
                tail.push(seg(Paint::Dim, format!("  {sz}")));
            }
        }
        family_rows(f, tail, w)
    };

    let b = s.bullet();
    let mut head = vec![seg(Paint::Bold, format!("{} packages", run.packages.len()))];
    for (label, value) in &run.totals {
        let label = label
            .to_lowercase()
            .replace("total ", "")
            .replace(" size", "");
        head.push(seg(Paint::Dim, format!(" {b} ")));
        head.push(seg(Paint::Plain, format!("{} {label}", tidy_size(value))));
    }
    let mut out = vec![line(&head, w, s)];
    // Versions: each column as wide as its own entries need, across every
    // group so the columns still line up — when that fits the width. It
    // does whenever one long name or version, not every column, set the
    // shared widths; versions past 16 columns are still cut, keeping the
    // change.
    let per_col: Option<Vec<[usize; 3]>> = (!names)
        .then(|| {
            let mut cw = vec![[0usize; 3]; cols];
            for (_, _, list, _) in &groups {
                for (c, &(a, n)) in split(list.len(), cols.min(list.len().max(1)))
                    .iter()
                    .enumerate()
                {
                    for p in &list[a..a + n] {
                        let v = |x: &Option<String>| {
                            x.as_deref().map_or(0, UnicodeWidthStr::width).min(16)
                        };
                        cw[c][0] = cw[c][0].max(p.name.width());
                        cw[c][1] = cw[c][1].max(if old_w > 0 { v(&p.old) } else { 0 });
                        cw[c][2] = cw[c][2].max(if new_w > 0 { v(&p.new) } else { 0 });
                    }
                }
            }
            cw
        })
        .filter(|cw| {
            let total: usize = cw
                .iter()
                .map(|[n, o, nn]| {
                    n + if old_w > 0 {
                        1 + o + 2 + arrow.width()
                    } else {
                        0
                    } + if new_w > 0 && old_w == 0 { 1 } else { 0 }
                        + nn
                        + if size_w > 0 { 2 + size_w } else { 0 }
                })
                .sum();
            total + gap * cols.saturating_sub(1) <= w
        });
    // A form with versions is only good if nothing in it is cut (but a
    // version past 16 columns): else the next, sparer form.
    if !names && per_col.is_none() {
        return (Vec::new(), false);
    }
    // A repo's download in bytes, when pacman listed sizes.
    let repo_bytes = |repo: &str| -> Option<f64> {
        run.packages
            .iter()
            .filter(|p| p.repo.as_deref().unwrap_or("packages") == repo)
            .map(|p| p.download.as_deref().and_then(bytes))
            .sum()
    };
    let heading = |repo: &str, n: usize| -> (String, String) {
        let size = repo_bytes(repo)
            .map(|by| format!(" {} {}", s.bullet(), size_pair(&format!("{by} B"), None)))
            .unwrap_or_default();
        (repo.to_string(), format!(" ({n}){size}"))
    };
    // Every heading's rule starts in one column, so their lengths compare.
    let rule_at = groups
        .iter()
        .map(|(r, n, _, _)| {
            let (a, b) = heading(r, *n);
            a.width() + b.width() + 1
        })
        .max()
        .unwrap_or(0);
    let mut shown = 0;
    let mut left: Vec<String> = Vec::new();
    for (gi, (repo, n, list, fams)) in groups.iter().enumerate() {
        // Column c holds `n / k` entries, one more for the first `n % k`:
        // 40 in 3 is 14, 13, 13. Names alone: each column as wide as its
        // own longest name, and as many columns as then fit.
        let (k, widths) = if names {
            let cap = if detail == Detail::TightNames {
                name_w
            } else {
                w
            };
            let fits = |k: usize| {
                let ws: Vec<usize> = split(list.len(), k)
                    .iter()
                    .map(|&(a, n)| {
                        list[a..a + n]
                            .iter()
                            .map(|p| p.name.width())
                            .max()
                            .unwrap_or(0)
                            .min(cap)
                    })
                    .collect();
                (ws.iter().sum::<usize>() + gap * (k - 1) <= w).then_some(ws)
            };
            (1..=list.len().max(1))
                .rev()
                .find_map(|k| fits(k).map(|ws| (k, ws)))
                .unwrap_or_else(|| (1, vec![name_w.min(w)]))
        } else {
            let k = cols.min(list.len().max(1));
            (k, vec![name_w; k])
        };
        let widths: Vec<[usize; 3]> = if names {
            widths.iter().map(|&n| [n, 0, 0]).collect()
        } else {
            per_col
                .clone()
                .unwrap_or_else(|| vec![[name_w, old_w, new_w]; k])
        };
        let parts = split(list.len(), k);
        let rows = parts.first().map_or(0, |p| p.1);
        let fam_rows: Vec<Vec<Seg>> = fams.iter().flat_map(&family).collect();
        // Room for this group, and — unless it is the last — a line to
        // say what is left after it.
        let more = usize::from(gi + 1 < groups.len());
        if !left.is_empty() || out.len() + 1 + rows + fam_rows.len() + more > max {
            left.push(format!("{repo} {n}"));
            continue;
        }
        // The repo's share of the download, when pacman listed sizes.
        let by = repo_bytes(repo);
        let (name, rest) = heading(repo, *n);
        let mut head = vec![seg(Paint::Bold, name), seg(Paint::Dim, rest)];
        // A rule to the edge, its heavy part this repo's share of the
        // whole download: where the bytes come from, at a glance.
        let all: Option<f64> = run
            .packages
            .iter()
            .map(|p| p.download.as_deref().and_then(bytes))
            .sum();
        if let (Some(by), Some(all)) = (by, all.filter(|a| *a > 0.0))
            && s.colored()
        {
            let used: usize = head.iter().map(|x| x.1.width()).sum();
            head.push(seg(Paint::Plain, " ".repeat(rule_at.saturating_sub(used))));
            let len = w.saturating_sub(rule_at.max(used) + 1);
            let heavy = ((by / all * len as f64).round() as usize).min(len);
            head.push(seg(Paint::Share, g(s, "━", "=").repeat(heavy)));
            head.push(seg(Paint::Dim, g(s, "─", "-").repeat(len - heavy)));
        }
        out.push(line(&head, w, s));
        for f in &fam_rows {
            out.push(line(f, w, s));
        }
        for r in 0..rows {
            let mut segs = Vec::new();
            for (c, &(a, n)) in parts.iter().enumerate() {
                if r >= n {
                    break;
                }
                let Some(p) = list.get(a + r) else {
                    break;
                };
                if c > 0 {
                    segs.push(seg(Paint::Plain, " ".repeat(gap)));
                }
                segs.extend(entry(p, widths[c]));
            }
            out.push(line(&segs, w, s));
        }
        shown += n;
    }
    let all = shown == run.packages.len();
    if !all {
        let more = run.packages.len() - shown;
        out.push(line(
            &[seg(
                Paint::Dim,
                format!(
                    "+{more} more in {} {b} the full list: paclens transcript",
                    left.join(", ")
                ),
            )],
            w,
            s,
        ));
    }
    (out, all)
}

/// The package pacman was installing when it printed line `at`.
fn package_at(run: &Run, at: usize) -> Option<String> {
    run.lines
        .get(..at)?
        .iter()
        .rev()
        .find_map(|l| match classify_screen(l, false) {
            ScreenEvent::Package { name, .. } => Some(name),
            ScreenEvent::PreHooks | ScreenEvent::PostHooks | ScreenEvent::Processing => {
                Some(String::new())
            }
            _ => None,
        })
        .filter(|n| !n.is_empty())
}

/// `t` broken at spaces into lines of at most `w` columns, each after the
/// first indented two; a word longer than a line stands alone.
pub(crate) fn wrap_words(t: &str, w: usize) -> Vec<String> {
    if t.width() <= w || w < 20 {
        return vec![t.to_string()];
    }
    let lead = t.len() - t.trim_start().len();
    let mut out = vec![t[..lead].to_string()];
    for word in t.split_whitespace() {
        let Some(cur) = out.last_mut() else { break };
        let fresh = cur.trim().is_empty();
        if !fresh && cur.width() + 1 + word.width() > w {
            out.push(format!("  {word}"));
        } else {
            if !fresh {
                cur.push(' ');
            }
            cur.push_str(word);
        }
    }
    out
}

/// `Warning:` painted as pacman paints its own `warning:`, when nothing
/// coloured it yet (systemd's, from a scriptlet).
fn warning_mark(l: &str, s: &Styles) -> String {
    match l.strip_prefix("Warning:") {
        Some(rest) if s.colored() => format!("{}{rest}", s.warn("Warning:")),
        _ => l.to_string(),
    }
}

/// `t` wrapped to `w`, breaking first at sentence ends (`. `) so a
/// message reads one sentence a line; a sentence too long still wraps.
fn sentences(t: &str, w: usize) -> Vec<String> {
    if t.width() <= w {
        return vec![t.to_string()];
    }
    let lead = &t[..t.len() - t.trim_start().len()];
    t.trim_start()
        .split_inclusive(". ")
        .flat_map(|x| wrap_flat(x.trim_end(), w.saturating_sub(lead.len())))
        .map(|r| format!("{lead}{r}"))
        .collect()
}

/// The command a message asks for, bold where it stands: the text of
/// `Run '…'`, or a line's `$ …`. A line pacman coloured stays as it is.
fn command_bold(l: &str, s: &Styles) -> String {
    if !s.colored() || l.contains('\u{1b}') && !l.contains("Run '") {
        return l.to_string();
    }
    if let Some((a, r)) = l.split_once("Run '")
        && let Some((c, z)) = r.split_once('\'')
    {
        return format!("{a}Run '{}'{z}", s.title(c));
    }
    let t = l.trim_start();
    match t.strip_prefix("$ ") {
        Some(c) => format!("{}$ {}", &l[..l.len() - t.len()], s.title(c)),
        None => l.to_string(),
    }
}

/// `t` wrapped to `w` at spaces, every row flush left.
fn wrap_flat(t: &str, w: usize) -> Vec<String> {
    wrap_words(t, w)
        .into_iter()
        .map(|r| r.trim_start().to_string())
        .collect()
}

/// pacman's `warning: NAME: local (A) is newer than REPO (B)` in a quiet
/// form that asks nothing: `≥ newer than repo  NAME  A › REPO B`.
fn newer_than_repo(l: &str, pad: usize, s: &Styles) -> Option<String> {
    let rest = l.strip_prefix("warning: ")?;
    let (name, rest) = rest.split_once(": local (")?;
    let (local, rest) = rest.split_once(") is newer than ")?;
    let (repo, rest) = rest.split_once(" (")?;
    let theirs = rest.strip_suffix(')')?;
    Some(format!(
        "{} {}",
        s.dim(g(s, "≥", ">=")),
        s.dim(&format!(
            "newer than repo  {name:<pad$}  {local} {} {repo} {theirs}",
            g(s, "›", ">")
        ))
    ))
}

/// Does the package message at line `at` start its block (no earlier line
/// of the same package's message), and does any line of the block ask the
/// user for something: a warning, a command to run, "make sure"?
fn message_block(run: &Run, at: usize, whose: &str, from: usize) -> (bool, bool) {
    let mine: Vec<usize> = run
        .unknown_at
        .iter()
        .chain(&run.warning_at)
        .copied()
        .filter(|&i| i >= from && package_at(run, i).as_deref() == Some(whose))
        .collect();
    let first = !mine.iter().any(|&i| i < at);
    let asks = mine
        .iter()
        .filter_map(|&i| run.lines.get(i))
        .any(|l| asks_user(l));
    (first, asks)
}

/// A message line that asks the user for something, by its own words.
fn asks_user(l: &str) -> bool {
    let low = l.to_lowercase();
    low.contains("warning") || low.contains("run '") || low.contains("make sure") || {
        let t = l.trim_start();
        t.starts_with("$ ") || t.starts_with("# ")
    }
}

/// Lines from here on are the transaction's own output: after the plan's
/// prompt line settled, i.e. after the user answered.
fn transaction_from(run: &Run) -> Option<usize> {
    plan(run).and_then(|(_, _, p)| p).map(|p| p + 1)
}

/// Is line `at` hook output? Inside `:: Running pre-transaction hooks...`
/// up to `:: Processing package changes...`, or after `:: Running
/// post-transaction hooks...`. A package's own install text (scriptlet
/// messages such as "add yourself to the input group") is not: it is a
/// message for the user and stays in scrollback.
fn in_hooks(run: &Run, at: usize) -> bool {
    let mut hooks = false;
    for l in run.lines.iter().take(at + 1) {
        match classify_screen(l, false) {
            ScreenEvent::PreHooks | ScreenEvent::PostHooks => hooks = true,
            ScreenEvent::Processing => hooks = false,
            _ => {}
        }
    }
    hooks
}

/// The last `n` unrecognised lines of the transaction (hook and scriptlet
/// chatter), oldest first. The full text stays in the transcript; a failure
/// shows its own context.
fn log_lines(run: &Run, n: usize) -> Vec<&String> {
    let Some(from) = transaction_from(run) else {
        return Vec::new();
    };
    // Only what the current hook or package printed: output belongs under
    // what produced it, and a new item starts with an empty tail.
    let item = run.lines.iter().rposition(|l| {
        matches!(
            classify_screen(l, false),
            ScreenEvent::Hook { .. }
                | ScreenEvent::Package { .. }
                | ScreenEvent::PreHooks
                | ScreenEvent::PostHooks
                | ScreenEvent::Processing
        )
    });
    let from = from.max(item.unwrap_or(0));
    // Unknown lines and the transaction's warnings (a warning shows here
    // while it is current, then in the receipt).
    let warnings = run
        .warning_at
        .iter()
        .filter_map(|&at| Some((at, run.lines.get(at)?)));
    let mut all: Vec<(usize, &String)> = run
        .unknown_at
        .iter()
        .copied()
        .zip(&run.unknown)
        .chain(warnings)
        .collect();
    all.sort_by_key(|&(at, _)| at);
    let mine: Vec<&String> = all
        .into_iter()
        .filter(|(at, _)| *at >= from && in_hooks(run, *at))
        .map(|(_, l)| l)
        .collect();
    let mut tail: Vec<&String> = mine.iter().rev().take(n).rev().copied().collect();
    // A hook that builds one thing after another (an initramfs per kernel)
    // repeats the same steps: keep the latest heading that says which.
    let heading = mine
        .iter()
        .rev()
        .find(|l| l.contains("==> Starting build:") || l.contains("Building initramfs"));
    if let Some(h) = heading
        && !tail.contains(h)
        && n > 1
    {
        tail.remove(0);
        tail.insert(0, h);
    }
    tail
}

/// The plan as pacman printed it: from `Package (N)` to the last total
/// (`start..end` in `run.lines`), and where its prompt line settled, if it has.
fn plan(run: &Run) -> Option<(usize, usize, Option<usize>)> {
    let start = run
        .lines
        .iter()
        .rposition(|l| l.starts_with("Package (") || l.starts_with("Packages ("))?;
    let prompt = run.lines[start..]
        .iter()
        .position(|l| is_prompt(l))
        .map(|i| start + i);
    let mut end = prompt.unwrap_or(run.lines.len());
    while end > start && run.lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    Some((start, end, prompt))
}

/// One frame of the live view. `sent` says what earlier frames already put
/// in `above`; the returned `Delivered` covers this frame too, so the same
/// run drawn again with it gives an empty `above`.
///
/// `run.lines` is counted in `Delivered::lines` by `nom` (every settled
/// line) and by the others for the plan only, which they print once —
/// at the prompt when it does not fit, otherwise once it is answered.
#[allow(clippy::too_many_arguments)]
pub fn frame(
    run: &Run,
    sent: Delivered,
    width: u16,
    height: u16,
    now: Duration,
    idle_prompt: Option<&[String]>,
    s: &Styles,
) -> (Frame, Delivered) {
    let w = usize::from(width);
    let height = usize::from(height);
    let mut above = Vec::new();
    let mut d = sent;
    // pacman's own lines as it coloured them, when colour is on.
    let shown: &[String] = if s.colored() && run.styled.len() == run.lines.len() {
        &run.styled
    } else {
        &run.lines
    };
    let plan = plan(run);
    // Unknown lines before line `stop` go up; with `print` false they are
    // passed over, because the plan already carried them.
    // `d.unknown` is a line position, not a count: the model may drop an
    // unknown line once a hook claims it, and a count would then skip one.
    let unknown = |above: &mut Vec<String>, d: &mut Delivered, stop: usize, print: bool| {
        let stop = stop.min(run.lines.len());
        if print {
            // Unknown lines and warnings, merged in screen order. The
            // transaction's unknown lines stay in the live tail instead.
            let quiet_from = transaction_from(run).unwrap_or(usize::MAX);
            // A warning from the transaction itself is in the live tail and
            // the receipt; up here it would be a third copy.
            let warnings = run
                .warning_at
                .iter()
                .filter(|&&at| at < quiet_from || !in_hooks(run, at))
                .filter_map(|&at| Some((at, shown.get(at)?)));
            let unknown = run.unknown_at.iter().zip(&run.unknown);
            let unknown = unknown
                .filter(|(at, _)| **at < quiet_from || !in_hooks(run, **at))
                .map(|(&at, l)| (at, shown.get(at).unwrap_or(l)));
            let mut new: Vec<(usize, &String)> = unknown
                .chain(warnings)
                .filter(|(at, _)| (d.unknown..stop).contains(at))
                .collect();
            new.sort_by_key(|&(at, _)| at);
            // Package messages hang off one name column: the name once per
            // message, right-aligned, then a gutter in the message's tier.
            let col = run
                .packages
                .iter()
                .map(|p| p.name.width())
                .max()
                .unwrap_or(0)
                .min(24)
                .min(w / 4);
            // Names in `newer than repo` lines share one width.
            let newer_w = run
                .lines
                .iter()
                .filter_map(|l| {
                    let r = l.strip_prefix("warning: ")?;
                    let (n, r) = r.split_once(": local (")?;
                    r.contains(") is newer than ").then(|| n.width())
                })
                .max()
                .unwrap_or(0);
            for (at, l) in new {
                if let Some(t) = run
                    .lines
                    .get(at)
                    .and_then(|p| newer_than_repo(p, newer_w, s))
                {
                    above.push(t);
                    continue;
                }
                // A package's own message says whose it is.
                let whose = (at >= quiet_from).then(|| package_at(run, at)).flatten();
                let Some(whose) = whose else {
                    // Plain text wraps at spaces under its own start; a line
                    // pacman coloured goes up as it is.
                    let body = if l.contains('\u{1b}') {
                        vec![l.clone()]
                    } else {
                        wrap_words(l, w)
                    };
                    for (i, b) in body.iter().enumerate() {
                        above.push(if i == 0 {
                            warning_mark(b, s)
                        } else {
                            b.clone()
                        });
                    }
                    continue;
                };
                let (first, asks) = message_block(run, at, &whose, quiet_from);
                let gutter = if asks {
                    s.warn(g(s, "▎", "|"))
                } else {
                    s.dim(g(s, "▎", "|"))
                };
                let pad = " ".repeat(col);
                if first && whose.width() > col {
                    above.push(whose.clone());
                }
                let body = if l.contains('\u{1b}') {
                    vec![l.clone()]
                } else {
                    sentences(l.trim_end(), w.saturating_sub(col + 3))
                };
                for (i, b) in body.iter().enumerate() {
                    let lead = if first && i == 0 && whose.width() <= col {
                        format!("{whose:>col$}")
                    } else {
                        pad.clone()
                    };
                    let b = if i == 0 {
                        warning_mark(b, s)
                    } else {
                        b.clone()
                    };
                    above.push(format!("{lead} {gutter} {}", command_bold(&b, s)));
                }
            }
        }
        d.unknown = d.unknown.max(stop);
    };
    // Unknown lines inside a plan not yet sent wait: the plan goes up
    // whole, in place, so sending them now would print them twice.
    let stop = match plan {
        Some((a, _, p)) if p.is_none_or(|p| sent.lines <= p) => a.max(sent.lines),
        _ => usize::MAX,
    };
    unknown(&mut above, &mut d, stop, true);

    // Once answered, the plan is gone: it was there to decide on, and the
    // region redraws over it. Nothing of it goes to scrollback.
    if idle_prompt.is_none()
        && let Some((_, _, Some(p))) = plan
        && d.lines <= p
    {
        d.lines = p + 1;
        // Lines pacman printed inside the plan that were not plan: they
        // go up now, since the plan that carried them is gone.
        unknown(&mut above, &mut d, usize::MAX, true);
    }

    let region = match idle_prompt {
        Some(rows) => {
            let prompt = rows.last().cloned().unwrap_or_default();
            match plan {
                Some((_, _, None)) if is_prompt(&prompt) => {
                    lands::plan_rows(run, &prompt, w, height, now, s)
                }
                // Verbatim: a cut prompt can lose its answer choices.
                _ => rows.to_vec(),
            }
        }
        None => lands::live(run, w, height, now, s),
    };
    let cursor = idle_prompt.is_some();
    (
        Frame {
            above,
            region,
            cursor,
        },
        d,
    )
}

/// A warning as the thing to do: `systemctl daemon-reload` and why,
/// `warp-svc.service changed on disk`, when it names a command to run and a
/// unit; else `warning` and the warning whole.
fn action(w: &str) -> (String, String) {
    let cmd = w
        .split_once("Run '")
        .and_then(|(_, r)| r.split_once('\''))
        .map(|(c, _)| c);
    let unit = w.split_whitespace().find(|t| {
        [".service", ".socket", ".timer", ".mount", ".path"]
            .iter()
            .any(|e| t.ends_with(e))
    });
    match (cmd, unit) {
        (Some(c), Some(_)) => (c.to_string(), sentence_head(w)),
        _ => ("warning".to_string(), w.to_string()),
    }
}

/// A message's first sentence, less its leading marks (`==> INFO:`,
/// `Warning:`) and closing stop: `Reboot is recommended due to …`.
fn sentence_head(t: &str) -> String {
    let mut t = t.trim();
    for m in ["==> ", "-> ", ":: ", "INFO: ", "Warning: ", "warning: "] {
        t = t.strip_prefix(m).unwrap_or(t);
    }
    let first = t.split_once(". ").map_or(t, |(a, _)| a);
    first.trim_end_matches('.').to_string()
}

/// The hook whose output carried note text `t`: its description, else its
/// file name.
fn hook_of(run: &Run, t: &str) -> Option<String> {
    run.pre_hooks
        .iter()
        .chain(&run.post_hooks)
        .find(|h| h.notes.iter().any(|n| n.text == t))
        .and_then(|h| h.file.clone().or_else(|| h.desc.clone()))
        .map(|d| d.trim_end_matches(".hook").to_string())
}

/// `12s`, `2m04s`, `1h02m`.
pub fn duration(d: Duration) -> String {
    let t = d.as_secs();
    match t {
        0..60 => format!("{t}s"),
        60..3600 => format!("{}m{:02}s", t / 60, t % 60),
        _ => format!("{}h{:02}m", t / 3600, t % 3600 / 60),
    }
}

/// The receipt on exit 0; the failure block otherwise.
pub fn closing(run: &Run, width: u16, transcript: &str, s: &Styles) -> Vec<String> {
    lands::closing(run, usize::from(width), transcript, s)
}

/// Pac-Man's bar, `cells + 2` columns wide, in the shell's colours.
fn track(pct: u8, cells: usize, mouth: Mouth, s: &Styles) -> String {
    skin::bar(pct, cells + 2, mouth, s.colored())
        .iter()
        .map(|(part, t)| match part {
            Part::Track => s.dim(t),
            Part::Pac => s.warn(t),
            Part::Full => s.success(t),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ColorTheme;
    use crate::update_view::model::fixture_run;
    use crate::update_view::screen::fixture_lines;
    use std::collections::HashMap;
    use unicode_width::UnicodeWidthStr;

    const Z: Duration = Duration::ZERO;
    const ESC: char = '\u{1b}';

    fn plain() -> Styles {
        Styles::resolve(true, ColorTheme::Dark, false)
    }
    /// Unicode glyphs, no colour.
    fn uni() -> Styles {
        Styles::resolve(false, ColorTheme::Dark, false)
    }
    fn colour() -> Styles {
        Styles::resolve(false, ColorTheme::Dark, true)
    }

    fn empty() -> Run {
        Run::new("pacman -Syu", HashMap::new(), HashMap::new())
    }

    /// The fixture's first `n` settled lines, not finished.
    fn partial(n: usize) -> Run {
        let mut r = empty();
        for l in fixture_lines().iter().take(n) {
            r.apply_line(l, Z);
        }
        r
    }

    fn draw(r: &Run, h: u16, s: &Styles) -> Frame {
        frame(r, Delivered::default(), 120, h, secs(120), None, s).0
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn strip(s: &str) -> String {
        let mut out = String::new();
        let mut esc = false;
        for c in s.chars() {
            match (esc, c) {
                (false, ESC) => esc = true,
                (true, c) if c.is_ascii_alphabetic() => esc = false,
                (true, _) => {}
                (false, c) => out.push(c),
            }
        }
        out
    }

    #[test]
    fn receipt_keeps_actionable_warnings_whole() {
        let mut r = fixture_run();
        let w = "Warning: The unit file of warp-svc.service changed on disk. Run 'systemctl daemon-reload' to reload units.";
        r.apply_line(w, Z);
        let c = closing(&r, 120, "/t", &plain());
        // The thing to do, with what it is about.
        assert!(
            c.iter().any(|l| l.contains("systemctl daemon-reload")
                && l.contains("warp-svc.service changed on disk")),
            "{c:?}"
        );
        // A warning that names no command stays whole.
        let mut r = fixture_run();
        let odd = "Warning: something odd happened and nothing says what to run about it.";
        r.apply_line(odd, Z);
        let c = closing(&r, 120, "/t", &plain());
        assert!(
            c.iter()
                .any(|l| l.ends_with("nothing says what to run about it.")),
            "{c:?}"
        );
        assert!(!c.iter().any(|l| l.contains("is newer than")), "{c:?}");
    }

    #[test]
    fn coloured_lines_go_up_in_colour_only_when_colour_is_on() {
        let mut r = empty();
        r.apply_line_styled("odd line", "\u{1b}[0;1modd line\u{1b}[0m", Z);
        let (f, _) = frame(&r, Delivered::default(), 120, 40, Z, None, &colour());
        assert_eq!(f.above, ["\u{1b}[0;1modd line\u{1b}[0m"]);
        let (f, _) = frame(&r, Delivered::default(), 120, 40, Z, None, &plain());
        assert_eq!(f.above, ["odd line"]);
    }

    #[test]
    fn warnings_go_up_in_screen_order() {
        let mut r = empty();
        r.apply_line("warning: foo: local (2-1) is newer than extra (1-1)", Z);
        let (f, _) = frame(&r, Delivered::default(), 120, 40, Z, None, &plain());
        assert_eq!(f.above, [">= newer than repo  foo  2-1 > extra 1-1"]);
    }

    #[test]
    fn receipt_names_reboot_and_rebuild() {
        let c = closing(&fixture_run(), 120, "/t", &uni()).join("\n");
        for want in ["reboot", "wps-office"] {
            assert!(c.contains(want), "{want} missing in\n{c}");
        }
        assert!(!c.contains("not recognised"), "{c}");
    }

    #[test]
    fn receipt_does_not_recount_what_scrollback_holds() {
        let mut r = fixture_run();
        r.unknown = vec!["odd".into(), "odder".into()];
        let c = closing(&r, 120, "/t", &uni());
        assert!(
            !c.iter()
                .any(|l| l.contains("more lines") || l.contains("quiet")),
            "{c:?}"
        );
    }

    #[test]
    fn failure_block_pins_errors_and_transcript() {
        let mut r = partial(151);
        r.apply_line("error: failed to commit transaction (conflicting files)", Z);
        r.finish(Some(1), secs(64));
        let c = closing(&r, 120, "/t", &uni());
        assert!(c[0].starts_with("✗ pacman exit 1"), "{c:?}");
        assert!(
            c.iter()
                .any(|l| l == "error: failed to commit transaction (conflicting files)")
        );
        // The mirror error never recovered on a failed run: pinned too.
        assert!(c.iter().any(|l| l.contains("failed retrieving file")));
        assert!(c.iter().any(|l| l.contains("( 3/38) upgrading zstd")));
        assert_eq!(
            c.last().map(String::as_str),
            Some("full output: paclens transcript (/t)")
        );
    }

    #[test]
    fn install_message_names_its_package() {
        let mut r = partial(60);
        r.apply_line(":: Processing package changes...", Z);
        r.apply_line("(1/2) upgrading ydotool     [----] 100%", Z);
        r.apply_line("Make sure your user is in the input group", Z);
        let at = r.lines.len() - 1;
        assert_eq!(package_at(&r, at).as_deref(), Some("ydotool"));
        r.apply_line(":: Running post-transaction hooks...", Z);
        assert_eq!(package_at(&r, r.lines.len()), None);
    }

    #[test]
    fn long_message_wraps_at_spaces_under_itself() {
        let t = "Warning: The unit file of warp-svc.service changed on disk. Run 'systemctl daemon-reload' to reload units.";
        let out = wrap_words(t, 40);
        assert!(out.iter().all(|l| l.width() <= 40), "{out:?}");
        assert!(out[1..].iter().all(|l| l.starts_with("  ")), "{out:?}");
        let joined: Vec<&str> = out.iter().flat_map(|l| l.split_whitespace()).collect();
        assert_eq!(joined, t.split_whitespace().collect::<Vec<_>>());
        assert_eq!(
            wrap_words("  $ usermod -aG input", 40),
            ["  $ usermod -aG input"]
        );
    }

    #[test]
    fn version_cut_keeps_the_change() {
        // Shared front goes first.
        assert_eq!(
            cut_version("2026.8.2110-1", Some("2026.8.2115-1"), 11),
            "…6.8.2110-1"
        );
        // Nothing shared past the first component: the end goes, the 155 stays.
        assert_eq!(
            cut_version("155.0.8059.84-1", Some("156.0.8078.47-1"), 11),
            "155.0.8059…"
        );
        assert_eq!(cut_version("1.2-1", Some("1.3-1"), 11), "1.2-1");
        assert_eq!(cut_version("1:20260916-1", None, 10), "1:2026091…");
    }

    #[test]
    fn plain_warning_gets_pacmans_colour() {
        let t = "Warning: unit changed";
        assert_eq!(warning_mark(t, &plain()), t);
        let c = warning_mark(t, &colour());
        assert!(c.contains('\u{1b}') && strip(&c) == t, "{c:?}");
    }

    #[test]
    fn signal_failure_says_so() {
        let mut r = empty();
        r.finish(None, Z);
        let c = closing(&r, 80, "/t", &uni());
        assert!(c[0].contains("pacman stopped by a signal"), "{c:?}");
    }

    #[test]
    fn hook_row_shows_elapsed_and_median() {
        use crate::update_view::medians::Median;
        let medians = HashMap::from([("60-x.hook".to_string(), Median { secs: 23, runs: 51 })]);
        let mut r = Run::new("pacman -Syu", medians, HashMap::new());
        r.apply_log(
            crate::update_view::log_line::classify_log(
                "[2026-10-16T11:37:21+0530] [ALPM] transaction completed",
            )
            .map(|x| x.1)
            .unwrap_or(crate::update_view::log_line::LogEvent::Other),
            secs(1),
        );
        r.apply_log(
            crate::update_view::log_line::classify_log(
                "[2026-10-16T11:37:21+0530] [ALPM] running '60-x.hook'...",
            )
            .map(|x| x.1)
            .unwrap_or(crate::update_view::log_line::LogEvent::Other),
            secs(1),
        );
        r.apply_line(":: Running post-transaction hooks...", secs(1));
        r.apply_line("(1/2) Doing x...", secs(3));
        let f = frame(&r, Delivered::default(), 120, 40, secs(15), None, &uni()).0;
        assert!(
            f.region
                .iter()
                .any(|l| l.ends_with("60-x.hook  12s · usual 23s")),
            "{:?}",
            f.region
        );
    }

    #[test]
    fn hook_past_its_median_counts_the_overrun() {
        use crate::update_view::medians::Median;
        let medians = HashMap::from([("60-x.hook".to_string(), Median { secs: 23, runs: 51 })]);
        let mut r = Run::new("pacman -Syu", medians, HashMap::new());
        r.apply_log(
            crate::update_view::log_line::classify_log(
                "[2026-10-16T11:37:21+0530] [ALPM] transaction completed",
            )
            .map(|x| x.1)
            .unwrap_or(crate::update_view::log_line::LogEvent::Other),
            secs(1),
        );
        r.apply_log(
            crate::update_view::log_line::classify_log(
                "[2026-10-16T11:37:21+0530] [ALPM] running '60-x.hook'...",
            )
            .map(|x| x.1)
            .unwrap_or(crate::update_view::log_line::LogEvent::Other),
            secs(1),
        );
        r.apply_line(":: Running post-transaction hooks...", secs(1));
        r.apply_line("(1/2) Doing x...", secs(3));
        let f = frame(&r, Delivered::default(), 120, 40, secs(30), None, &uni()).0;
        let t = f.region.join("\n");
        assert!(t.contains("27s · usual 23s"), "{t}");
    }

    #[test]
    fn frame_lines_never_exceed_width() {
        let runs = [partial(30), partial(120), partial(161), fixture_run()];
        for s in [plain(), colour()] {
            for r in &runs {
                {
                    let f = frame(r, Delivered::default(), 40, 30, secs(99), None, &s).0;
                    for l in &f.region {
                        let bare = strip(l);
                        assert!(bare.width() <= 40, "{bare:?}");
                        // The last escape in a line is a reset (all, or colour).
                        if let Some(i) = l.rfind(ESC) {
                            let tail = &l[i..];
                            assert!(
                                ["\u{1b}[0m", "\u{1b}[m", "\u{1b}[39m"]
                                    .iter()
                                    .any(|r| tail.starts_with(r)),
                                "{l:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn colour_reaches_the_region() {
        let f = draw(&partial(161), 40, &colour());
        assert!(f.region.iter().any(|l| l.contains(ESC)));
    }

    #[test]
    fn permanent_lines_are_delivered_once() {
        let mut r = partial(120);
        {
            let (f1, d1) = frame(&r, Delivered::default(), 120, 40, Z, None, &plain());
            let (f2, d2) = frame(&r, d1, 120, 40, Z, None, &plain());
            assert!(f2.above.is_empty(), "{:?}", f2.above);
            assert_eq!(d1, d2);
            let _ = f1;
        }
        let (_, d) = frame(&r, Delivered::default(), 120, 40, Z, None, &plain());
        r.apply_line(":: Running post-transaction hooks...", Z);
        for l in ["odd one", "odd two", "odd three"] {
            r.apply_line(l, Z);
        }
        // Hook chatter: the live tail, never scrollback.
        let (f, _) = frame(&r, d, 120, 40, Z, None, &plain());
        assert!(f.above.is_empty(), "{:?}", f.above);
    }

    #[test]
    fn whole_plan_shown_at_prompt() {
        let lines = fixture_lines();
        let r = partial(58);
        let prompt = vec![lines[58].clone()];
        let (f, d) = frame(
            &r,
            Delivered::default(),
            120,
            49,
            Z,
            Some(&prompt),
            &plain(),
        );
        assert!(f.region[2].contains("plan"), "{:?}", f.region);
        for repo in ["cachyos (", "core (", "extra (", "multilib ("] {
            assert!(
                f.region.iter().any(|l| l.starts_with(repo)),
                "no {repo}: {:?}",
                f.region
            );
        }
        assert!(
            f.region
                .iter()
                .any(|l| l.contains("zed") && l.contains("1.24.2-1"))
        );
        assert_eq!(f.region.last(), Some(&lines[58]));
        // Lives in the region only.
        assert!(f.above.iter().all(|l| !l.contains("zed")), "{:?}", f.above);
        let (f, _) = frame(&r, d, 120, 49, Z, Some(&prompt), &plain());
        assert!(f.above.is_empty());
        // Too short for all groups: the rest is counted, not dropped silently.
        let (f, _) = frame(
            &r,
            Delivered::default(),
            120,
            12,
            Z,
            Some(&prompt),
            &plain(),
        );
        assert!(
            f.region.iter().any(|l| l.contains(" more")),
            "{:?}",
            f.region
        );
    }

    #[test]
    fn plan_group_is_split_evenly_over_the_columns() {
        let mut r = empty();
        for i in 0..20 {
            r.packages.push(crate::update_view::model::Pkg {
                name: format!("pkg{i:02}"),
                repo: Some("cachyos".into()),
                old: Some("1.0-1".into()),
                new: Some("1.1-1".into()),
                ..Default::default()
            });
        }
        let rows_under_heading = |w: usize| {
            let out = compact_plan(&r, w, 40, &plain());
            out.iter().skip(2).count()
        };
        // name, old, ` -> ` (plain arrow), new; columns 3 apart.
        let cell = 5 + 1 + 5 + 4 + 5;
        assert_eq!(rows_under_heading(cell), 20);
        assert_eq!(rows_under_heading(2 * cell + 3), 10);
        assert_eq!(rows_under_heading(3 * cell + 6), 7);
    }

    #[test]
    fn plan_drops_detail_before_packages() {
        let mut r = empty();
        for i in 0..12 {
            r.packages.push(crate::update_view::model::Pkg {
                name: format!("pkg{i:02}"),
                repo: Some("core".into()),
                old: Some("1.0-1".into()),
                new: Some("1.1-1".into()),
                download: Some("1.00 MiB".into()),
                ..Default::default()
            });
        }
        // 43 columns: one full entry (30 wide) per row would need 14 rows;
        // without sizes two (20 wide) fit side by side.
        let out = compact_plan(&r, 43, 9, &plain());
        let t = out.join("\n");
        assert!(!t.contains("more"), "{t}");
        // Sizes left the rows; the repo heading keeps the total.
        assert!(!out[2..].join("\n").contains("MiB"), "{t}");
        assert!(out[1].ends_with("12.0 MiB"), "{t}");
        assert!(t.contains("1.0-1 -> 1.1-1"), "{t}");
        // Roomy: everything, sizes too.
        let t = compact_plan(&r, 40, 40, &plain()).join("\n");
        assert!(t.contains("1.0 MiB"), "{t}");
    }

    #[test]
    fn names_only_columns_take_their_own_width() {
        let mut r = empty();
        for n in ["a-very-long-package-x", "b", "c", "d"] {
            r.packages.push(crate::update_view::model::Pkg {
                name: n.into(),
                repo: Some("extra".into()),
                ..Default::default()
            });
        }
        // One shared width (21) would fit one column in 30; each column at
        // its own width fits all four on one row, nothing cut.
        let out = compact_plan(&r, 30, 3, &plain());
        assert_eq!(out.len(), 3, "{out:?}");
        assert_eq!(out[2].trim_end(), "a-very-long-package-x  b  c  d");
        assert_eq!(split(40, 3), [(0, 14), (14, 13), (27, 13)]);
    }

    #[test]
    fn families_fold_into_one_entry() {
        let pkgs: Vec<crate::update_view::model::Pkg> = ["fw-a", "fw-b", "fw-c", "zed", "x-1"]
            .iter()
            .map(|n| crate::update_view::model::Pkg {
                name: (*n).into(),
                new: Some("2-1".into()),
                old: Some(if *n == "fw-c" { "0-1" } else { "1-1" }.into()),
                download: Some("1.00 MiB".into()),
                ..Default::default()
            })
            .collect();
        let refs: Vec<&crate::update_view::model::Pkg> = pkgs.iter().collect();
        // Versions differ: folded only when anything may fold.
        let (singles, fams) = fold_families(&refs, false);
        assert_eq!((singles.len(), fams.len()), (5, 0));
        let (singles, fams) = fold_families(&refs, true);
        let names: Vec<&str> = singles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["zed", "x-1"]);
        assert_eq!(fams[0].prefix, "fw-");
        assert_eq!(fams[0].members, ["a", "b", "c"]);
        assert_eq!(fams[0].new.as_deref(), Some("2-1"));
        assert_eq!(fams[0].old, None);
        assert_eq!(fams[0].size.as_deref(), Some("3.0 MiB"));
    }

    #[test]
    fn family_wraps_its_members_under_the_brace() {
        let f = Family {
            prefix: "linux-firmware-".into(),
            members: ["amd", "amdgpu", "atheros", "intel", "nvidia"]
                .map(String::from)
                .to_vec(),
            old: None,
            new: None,
            size: None,
        };
        let rows: Vec<String> = family_rows(&f, vec![seg(Paint::Plain, "1-1")], 32)
            .iter()
            .map(|r| line(r, 32, &plain()))
            .collect();
        assert_eq!(
            rows,
            [
                "linux-firmware-{amd,amdgpu,",
                "                atheros,intel,",
                "                nvidia}  1-1",
            ]
        );
    }

    #[test]
    fn plan_columns_differ_by_one_at_most() {
        let mut r = empty();
        for i in 0..40 {
            r.packages.push(crate::update_view::model::Pkg {
                name: format!("p{i:02}"),
                repo: Some("extra".into()),
                ..Default::default()
            });
        }
        // 16 rows: too few for 2 columns of 20, so names pack closer
        // (3 wide + 2 gap) into 3 columns.
        let out = compact_plan(&r, 13, 16, &plain());
        assert_eq!(out[2].trim_end(), "p00  p14  p27");
        assert_eq!(out[14].trim_end(), "p12  p26  p39");
        assert_eq!(out[15].trim_end(), "p13");
        assert_eq!(out.len(), 2 + 14);
    }

    #[test]
    fn plan_is_wiped_after_the_answer() {
        let lines = fixture_lines();
        let r = partial(60);
        let (f, _) = frame(&r, Delivered::default(), 120, 49, Z, None, &plain());
        assert!(
            !f.above.contains(&lines[15]) && !f.above.contains(&lines[58]),
            "{:?}",
            f.above
        );
    }

    #[test]
    fn prompt_shows_pacman_screen_tail() {
        let r = partial(1);
        let rows = vec![
            "…".to_string(),
            ":: Proceed with installation? [Y/n]".to_string(),
        ];
        let (f, _) = frame(&r, Delivered::default(), 120, 40, Z, Some(&rows), &plain());
        assert_eq!(f.region, rows);
    }

    #[test]
    fn unknown_line_claimed_by_a_late_hook_does_not_break_delivery() {
        let log = |r: &mut Run, l: &str| {
            if let Some((_, ev)) = crate::update_view::log_line::classify_log(l) {
                r.apply_log(ev, Z);
            }
        };
        let hook = "[2026-10-16T11:37:25+0530] [ALPM] running 'rebuild-detector.hook'...";
        for frame_between in [true, false] {
            let mut r = empty();
            log(
                &mut r,
                "[2026-10-16T11:37:21+0530] [ALPM] transaction completed",
            );
            for l in [
                ":: Running post-transaction hooks...",
                "(1/1) Check foreign packages",
                "foreign foo",
            ] {
                r.apply_line(l, Z);
            }
            let mut d = Delivered::default();
            if frame_between {
                let (f, sent) = frame(&r, d, 120, 40, Z, None, &plain());
                assert!(f.above.contains(&"foreign foo".to_string()));
                d = sent;
            }
            log(&mut r, hook);
            let (f, _) = frame(&r, d, 120, 40, Z, None, &plain());
            assert!(
                !f.above.contains(&"foreign foo".to_string()),
                "{:?}",
                f.above
            );
        }
    }

    #[test]
    fn prompt_with_echoed_answer_is_a_prompt() {
        for l in [
            ":: Proceed with installation? [Y/n]",
            ":: Proceed with installation? [Y/n] y",
            ":: Proceed with installation? [Y/n] n",
            ":: Remove foo? [y/N] yes",
        ] {
            assert!(is_prompt(l), "{l}");
        }
        assert!(!is_prompt("[Y/n] is what pacman asks, said the wiki"));
    }

    #[test]
    fn unknown_line_after_an_answered_prompt_goes_to_the_live_tail() {
        let lines = fixture_lines();
        let mut r = partial(58);
        r.apply_line(&format!("{} y", lines[58]), Z);
        r.apply_line(":: Running post-transaction hooks...", Z);
        r.apply_line("custom hook notice", Z);
        let (f, _) = frame(&r, Delivered::default(), 120, 49, Z, None, &plain());
        assert!(
            !f.above.contains(&"custom hook notice".to_string()),
            "{:?}",
            f.above
        );
    }

    #[test]
    fn hook_output_stays_with_its_own_hook() {
        let lines = fixture_lines();
        let mut r = partial(60);
        for l in [
            ":: Running post-transaction hooks...",
            "(1/2) Updating linux initcpios...",
            "==> Building image",
            "(2/2) Updating the MIME type database...",
        ] {
            r.apply_line(l, Z);
        }
        let _ = lines;
        let f = draw(&r, 40, &plain());
        assert!(
            !f.region.iter().any(|l| l.contains("Building image")),
            "{:?}",
            f.region
        );
        r.apply_line("mime output", Z);
        let f = draw(&r, 40, &plain());
        assert!(
            f.region.iter().any(|l| l.contains("mime output")),
            "{:?}",
            f.region
        );
    }

    #[test]
    fn narrow_terminal_download_frame_does_not_panic() {
        let mut r = partial(120);
        r.in_flight.push(crate::update_view::model::InFlight {
            name: "zed".into(),
            pct: 40,
            detail: "1.0 MiB 1.0 MiB/s 00:10".into(),
            queued: false,
            stalled: false,
            stalled_since: None,
            done_at: None,
        });
        for w in [1u16, 10, 23, 24] {
            let _ = frame(&r, Delivered::default(), w, 40, Z, None, &plain());
        }
    }

    #[test]
    fn download_rows_keep_their_last_column() {
        let mut r = partial(120);
        r.in_flight.push(crate::update_view::model::InFlight {
            name: "zed".into(),
            pct: 40,
            detail: "1055.4 MiB 1503 KiB/s 00:02:51".into(),
            queued: false,
            stalled: false,
            stalled_since: None,
            done_at: None,
        });
        // Colour too: the bar's escape codes must not eat the line's width.
        for st in [plain(), colour()] {
            for w in [80u16, 120, 154, 181] {
                let f = frame(&r, Delivered::default(), w, 40, Z, None, &st).0;
                let row = f.region.iter().find(|l| l.contains("zed")).unwrap();
                let row = strip(row);
                assert!(row.ends_with("40%"), "w={w}: {row:?}");
                assert!(row.width() < usize::from(w), "w={w}");
            }
        }
    }

    #[test]
    fn cached_packages_are_not_counted_as_queued() {
        // 78 of 79 cached, one file downloading: pacman prints no Total
        // row, so the plan's total must not turn into `78 queued`.
        let mut r = partial(120);
        let d = r
            .phases
            .iter_mut()
            .find(|p| p.kind == PhaseKind::Download)
            .unwrap();
        d.pct = None;
        d.done = 0;
        d.total = Some(79);
        r.in_flight.retain(|f| !f.queued);
        r.in_flight.truncate(1);
        let f = draw(&r, 40, &plain());
        assert!(
            !f.region.iter().any(|l| strip(l).contains("queued")),
            "{:?}",
            f.region
        );
    }

    #[test]
    fn transaction_warning_shows_live_before_the_end() {
        let lines = fixture_lines();
        let mut r = partial(60);
        r.apply_line(":: Processing package changes...", Z);
        r.apply_line("(1/38) upgrading foo", Z);
        r.apply_line(
            "Warning: The unit file of x.service changed on disk. Run 'systemctl daemon-reload'.",
            Z,
        );
        let _ = lines;
        // Outside the hooks a warning is a message for the user: it goes up
        // at once and stays.
        let f = draw(&r, 40, &plain());
        assert!(
            f.above.iter().any(|l| l.contains("daemon-reload")),
            "{:?}",
            f.above
        );
    }

    #[test]
    fn package_install_message_stays_in_scrollback() {
        let lines = fixture_lines();
        let mut r = partial(58);
        r.apply_line(&format!("{} y", lines[58]), Z);
        r.apply_line(":: Processing package changes...", Z);
        r.apply_line("(1/38) upgrading ydotool", Z);
        r.apply_line("Make sure your user is in the `input` group", Z);
        r.apply_line("(2/38) upgrading zed", Z);
        let (f, _) = frame(&r, Delivered::default(), 120, 49, Z, None, &plain());
        assert!(
            f.above.iter().any(|l| l.contains("`input` group")),
            "{:?}",
            f.above
        );
    }

    #[test]
    fn long_idle_prompt_is_kept_verbatim() {
        let r = partial(1);
        let rows = vec![":: Replace foo with extra/bar? [Y/n]".to_string()];
        let (f, _) = frame(&r, Delivered::default(), 12, 40, Z, Some(&rows), &plain());
        assert_eq!(f.region, rows);
    }

    #[test]
    fn unknown_line_in_plan_goes_up_once() {
        let lines = fixture_lines();
        for height in [49, 20] {
            let mut r = partial(13);
            r.apply_line("before plan", Z);
            r.apply_line(&lines[13], Z);
            r.apply_line("odd notice", Z);
            let (f, d) = frame(&r, Delivered::default(), 120, height, Z, None, &plain());
            let mut above = f.above;
            for l in &lines[14..59] {
                r.apply_line(l, Z);
            }
            let prompt = vec![lines[58].clone()];
            let (f, d) = frame(&r, d, 120, height, Z, Some(&prompt), &plain());
            above.extend(f.above);
            r.apply_line(&lines[59], Z);
            r.apply_line(":: Running post-transaction hooks...", Z);
            r.apply_line("after prompt", Z);
            let (f, _) = frame(&r, d, 120, height, Z, None, &plain());
            above.extend(f.above);
            for t in ["before plan", "odd notice"] {
                let n = above.iter().filter(|l| *l == t).count();
                assert_eq!(n, 1, "height {height} {t:?}: {above:?}");
            }
            assert!(
                !above.iter().any(|l| l == "after prompt"),
                "height {height}"
            );
            let at = |t: &str| above.iter().position(|l| l == t);
            assert!(at("before plan") < at("odd notice"));
            assert!(at(&lines[13]).is_none(), "plan header went to scrollback");
            assert!(!above.contains(&lines[58]), "height {height}");
        }
    }

    #[test]
    fn candy_bar_matches_pacman_on_screen() {
        // Fixture lines 101 and 105: 3% and 4% of pacman's 64-cell bar.
        let lines = fixture_lines();
        for (i, pct) in [(101, 3u8), (105, 4)] {
            let on_screen = lines[i]
                .split_once('[')
                .and_then(|(_, r)| r.split_once(']'))
                .map(|(b, _)| b.to_string());
            assert_eq!(
                Some(
                    track(pct, 64, Mouth::Chew, &plain())
                        .trim_matches(['[', ']'])
                        .to_string()
                ),
                on_screen
            );
        }
    }

    #[test]
    fn durations_read_like_a_stopwatch() {
        assert_eq!(duration(secs(12)), "12s");
        assert_eq!(duration(secs(124)), "2m04s");
        assert_eq!(duration(secs(3725)), "1h02m");
    }

    #[test]
    fn newer_than_repo_reads_quiet_and_keeps_every_figure() {
        assert_eq!(
            newer_than_repo(
                "warning: foo: local (2-1) is newer than extra (1-1)",
                5,
                &uni()
            )
            .as_deref(),
            Some("≥ newer than repo  foo    2-1 › extra 1-1")
        );
        assert_eq!(newer_than_repo("warning: something else", 0, &uni()), None);
    }

    #[test]
    fn sentences_break_at_sentence_ends_first() {
        let t = "One sentence here. Run 'this' to fix it.";
        assert_eq!(
            sentences(t, 30),
            ["One sentence here.", "Run 'this' to fix it."]
        );
        assert_eq!(sentences(t, 80), [t]);
    }

    #[test]
    fn asks_user_reads_the_message_own_words() {
        assert!(asks_user("Warning: unit changed"));
        assert!(asks_user("  $ usermod -aG input $USER"));
        assert!(asks_user("Make sure your user is in the group"));
        assert!(!asks_user("You can add custom flags in user-flags.conf"));
    }

    /// A package's message at line `at` after the plan is answered.
    fn with_message(lines: &[&str]) -> Run {
        let all = fixture_lines();
        let mut r = partial(58);
        r.apply_line(&format!("{} y", all[58]), Z);
        r.apply_line(":: Processing package changes...", Z);
        r.apply_line("( 1/38) upgrading ydotool  [##] 100%", Z);
        for l in lines {
            r.apply_line(l, Z);
        }
        r.apply_line("(2/38) upgrading zed", Z);
        r
    }

    #[test]
    fn package_messages_hang_off_the_name_column() {
        let r = with_message(&[
            "Make sure your user is in the `input` group:",
            "  $ usermod -aG input $USER",
        ]);
        let (f, _) = frame(&r, Delivered::default(), 120, 40, Z, None, &plain());
        let msg: Vec<&String> = f.above.iter().filter(|l| l.contains(" | ")).collect();
        assert_eq!(msg.len(), 2, "{:?}", f.above);
        // The name once, right-aligned, then the gutter on every line.
        assert!(
            msg[0].trim_start().starts_with("ydotool | Make sure"),
            "{msg:?}"
        );
        assert!(msg[1].trim_start().starts_with("|   $ usermod"), "{msg:?}");
        assert_eq!(msg[0].find('|'), msg[1].find('|'));
    }

    #[test]
    fn a_dollar_line_in_a_package_message_is_a_step_to_do() {
        let r = with_message(&[
            "Make sure your user is in the `input` group:",
            "  $ usermod -aG input $USER",
        ]);
        let c = closing(&r, 160, "/t", &plain());
        let step = c.iter().find(|l| l.contains("usermod -aG input $USER"));
        assert!(step.is_some_and(|l| l.contains("<- ydotool")), "{c:?}");
    }

    #[test]
    fn command_bold_marks_only_the_command() {
        let c = colour();
        let l = command_bold("Run 'systemctl daemon-reload' to reload units.", &c);
        assert_eq!(strip(&l), "Run 'systemctl daemon-reload' to reload units.");
        assert!(l.contains(&c.title("systemctl daemon-reload")), "{l:?}");
        let l = command_bold("  $ usermod -aG input $USER", &c);
        assert!(l.starts_with("  $ ") && l.contains(&c.title("usermod -aG input $USER")));
        assert_eq!(command_bold("Run 'x' now", &plain()), "Run 'x' now");
        assert_eq!(command_bold("nothing here", &c), "nothing here");
    }

    #[test]
    fn sentence_head_is_the_first_sentence_less_its_marks() {
        assert_eq!(
            sentence_head("==> INFO: Reboot is recommended due to x. More."),
            "Reboot is recommended due to x"
        );
        assert_eq!(
            sentence_head("Warning: The unit changed on disk."),
            "The unit changed on disk"
        );
    }

    #[test]
    fn queued_row_says_count_first_and_cuts_with_an_ellipsis() {
        let s = plain();
        let n = ["fwupd", "obsidian", "php", "loupe"];
        assert_eq!(
            queued_row(&n, 4, 80, &s),
            "4 queued  fwupd - obsidian - php - loupe"
        );
        // More wait than pacman lists yet: the plan's count, and `…`.
        assert_eq!(queued_row(&n[..1], 9, 80, &s), "9 queued  fwupd - …");
        assert_eq!(queued_row(&[], 9, 80, &s), "9 queued");
        // Room for two names and the `- ...` mark, not three.
        let r = queued_row(&n, 4, 33, &s);
        assert!(r.starts_with("4 queued  fwupd - obsidian"), "{r}");
        assert!(r.ends_with('…') && r.width() <= 33, "{r}");
        // Not even one name fits: still the count, and the mark.
        assert_eq!(queued_row(&n, 4, 12, &s), "4 queued  …");
    }

    #[test]
    fn clock_waits_for_pacmans_first_phase() {
        let mut r = empty();
        assert_eq!(elapsed(&r, secs(4)), Duration::ZERO);
        r.apply_line(":: Synchronizing package databases...", secs(4));
        assert_eq!(elapsed(&r, secs(6)), secs(2));
    }

    #[test]
    fn eta_is_unknown_while_nothing_moves() {
        assert_eq!(known_eta("0.00 B/s", "00:00".into()), "--:--");
        assert_eq!(known_eta("2.3 MiB/s", "00:12".into()), "00:12");
    }

    #[test]
    fn nothing_is_drawn_before_pacmans_first_phase() {
        let mut r = empty();
        {
            assert!(draw(&r, 40, &plain()).region.is_empty());
        }
        r.apply_line(":: Synchronizing package databases...", secs(1));
        assert!(!draw(&r, 40, &plain()).region.is_empty());
    }
}
