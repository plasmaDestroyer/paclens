use std::io::{self, Write};
use std::time::Duration;

use crossterm::cursor::MoveUp;
use crossterm::queue;
use crossterm::terminal::{Clear, ClearType};
use unicode_width::UnicodeWidthChar;

use crate::cli::style::Styles;

use super::model::{Outcome, Run};
use super::render::{Delivered, Frame, frame};

const HIDE: &str = "\x1b[?25l";
const SHOW: &str = "\x1b[?25h";
const BLOCK: &str = "\x1b[7m \x1b[27m";

pub struct CursorGuard;

impl Drop for CursorGuard {
    fn drop(&mut self) {
        let mut out = io::stdout();
        let _ = write!(out, "{SHOW}");
        let _ = out.flush();
    }
}

/// The cursor always sits on the row under the region.
#[derive(Default)]
pub struct Region {
    height: u16,
    /// Kept because a resized terminal re-wraps them. Assumes it reflows: one that cuts lines is
    /// moved up too far.
    drawn: Vec<String>,
    cols: u16,
}

impl Region {
    pub fn new() -> Self {
        Self::default()
    }

    /// A region taller than `rows - 1` keeps its last rows: `MoveUp` cannot reach rows already in
    /// scrollback.
    pub fn draw(
        &mut self,
        out: &mut impl Write,
        frame: &Frame,
        rows: u16,
        cols: u16,
    ) -> io::Result<()> {
        // Synchronized update (mode 2026): the frame shows whole or not at all. Other terminals
        // ignore it.
        write!(out, "\x1b[?2026h{HIDE}")?;
        self.cols = cols;
        self.erase(out)?;
        for l in &frame.above {
            put(out, l)?;
        }
        // The real cursor never moves into the region: every redraw counts up from the row below
        // it.
        let mut region = frame.region.clone();
        if frame.cursor
            && let Some(l) = region.last_mut()
        {
            l.push_str(BLOCK);
        }
        let room = usize::from(rows.saturating_sub(1));
        let (mut used, mut skip) = (0, region.len());
        for l in region.iter().rev() {
            let h = rows_of(l, cols);
            if used + h > room {
                break;
            }
            used += h;
            skip -= 1;
        }
        self.drawn = region[skip..].to_vec();
        for l in &region[skip..] {
            put(out, l)?;
        }
        // The last line alone is too tall: keep its end, where a prompt has its answer choices.
        if skip == region.len()
            && room > 0
            && let Some(whole) = region.last()
        {
            let end = tail_fit(whole, room, cols);
            used = rows_of(&end, cols);
            put(out, &end)?;
            self.drawn = vec![end];
        }
        queue!(out, Clear(ClearType::FromCursorDown))?;
        self.height = u16::try_from(used).unwrap_or(u16::MAX);
        write!(out, "\x1b[?2026l")?;
        out.flush()
    }

    pub fn close(&mut self, out: &mut impl Write, lines: &[String]) -> io::Result<()> {
        self.erase(out)?;
        self.leave(out, lines)
    }

    pub fn leave(&mut self, out: &mut impl Write, lines: &[String]) -> io::Result<()> {
        for l in lines {
            put(out, l)?;
        }
        queue!(out, Clear(ClearType::FromCursorDown))?;
        self.height = 0;
        self.drawn.clear();
        write!(out, "{SHOW}")?;
        out.flush()
    }

    pub fn resize(&mut self, cols: u16) {
        self.cols = cols;
    }

    fn erase(&mut self, out: &mut impl Write) -> io::Result<()> {
        let up = if self.cols == 0 || self.drawn.is_empty() {
            self.height
        } else {
            let n: usize = self.drawn.iter().map(|l| rows_of(l, self.cols)).sum();
            u16::try_from(n).unwrap_or(u16::MAX)
        };
        if up > 0 {
            queue!(out, MoveUp(up))?;
        }
        // No erase to the screen's end from the top row: tmux and others push that into scrollback,
        // a copy per frame.
        write!(out, "\r")
    }
}

/// Clears its own row first, and the rest of its last wrapped row after.
fn put(out: &mut impl Write, l: &str) -> io::Result<()> {
    write!(out, "\x1b[2K{l}\x1b[K\r\n")
}

/// Leaves colour escapes out.
fn visible(line: &str) -> impl Iterator<Item = char> + '_ {
    let mut esc = false;
    line.chars().filter(move |&c| match (esc, c) {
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
}

/// A wide character that does not fit at the end of a row starts the next one, as terminals do.
fn rows_of(line: &str, cols: u16) -> usize {
    let cols = usize::from(cols.max(1));
    let (mut rows, mut col) = (1, 0);
    for w in visible(line).filter_map(|c| c.width()).filter(|&w| w > 0) {
        if col + w > cols {
            rows += 1;
            col = 0;
        }
        col += w;
    }
    rows
}

/// The end of `line` that fits, without colour.
fn tail_fit(line: &str, room: usize, cols: u16) -> String {
    let chars: Vec<char> = visible(line).collect();
    let mut start = chars.len();
    while start > 0 {
        let candidate: String = chars[start - 1..].iter().collect();
        if rows_of(&candidate, cols) > room {
            break;
        }
        start -= 1;
    }
    chars[start..].iter().collect()
}

pub struct Painter {
    live: bool,
    rows: u16,
    cols: u16,
    region: Region,
    sent: Delivered,
    /// Plain mode: the unfinished line already printed while pacman waited.
    shown: String,
    /// Raw mode turns off the terminal's own `\n` to `\r\n`, so plain lines need `\r\n` there.
    eol: &'static str,
}

impl Painter {
    pub fn new(live: bool, rows: u16, cols: u16) -> Self {
        Self {
            live,
            rows,
            cols,
            region: Region::new(),
            sent: Delivered::default(),
            shown: String::new(),
            eol: "\n",
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.region.resize(cols);
        self.rows = rows;
        self.cols = cols;
    }

    /// For while stdin is in raw mode.
    pub fn raw(mut self) -> Self {
        self.eol = "\r\n";
        self
    }

    pub fn line(&mut self, out: &mut impl Write, line: &str) -> io::Result<()> {
        if !self.live {
            let rest = line.strip_prefix(self.shown.as_str()).unwrap_or(line);
            write!(out, "{rest}{}", self.eol)?;
            self.shown.clear();
        }
        Ok(())
    }

    /// Plain mode: no newline, so a piped run still shows the question. Later calls print only what
    /// the answer changes.
    pub fn prompt(&mut self, out: &mut impl Write, partial: &str, idle: bool) -> io::Result<()> {
        if self.live || partial == self.shown || (self.shown.is_empty() && !idle) {
            return Ok(());
        }
        let same = self
            .shown
            .chars()
            .zip(partial.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let gone = self.shown.chars().count() - same;
        let added: String = partial.chars().skip(same).collect();
        write!(out, "{}{added}", "\x08 \x08".repeat(gone))?;
        self.shown = partial.to_string();
        out.flush()
    }

    /// `idle`: pacman's screen tail while it waits for an answer.
    pub fn tick(
        &mut self,
        out: &mut impl Write,
        run: &Run,
        now: Duration,
        idle: Option<&[String]>,
        s: &Styles,
    ) -> io::Result<()> {
        if !self.live {
            return Ok(());
        }
        // One column short of the edge: terminals differ on when a full row wraps.
        let w = self.cols.saturating_sub(1).max(1);
        let (f, d) = frame(run, self.sent, w, self.rows, now, idle, s);
        self.sent = d;
        self.region.draw(out, &f, self.rows, self.cols)?;
        // Terminal progress (OSC 9;4).
        if let Some(share) = run.progress(now) {
            write!(out, "\x1b]9;4;1;{share}\x07")?;
            out.flush()?;
        }
        Ok(())
    }

    /// A failed run keeps its region on screen, with `lines` under it.
    pub fn close(&mut self, out: &mut impl Write, run: &Run, lines: &[String]) -> io::Result<()> {
        let failed = matches!(run.outcome(), Outcome::Failed(_));
        if !self.live {
            if !self.shown.is_empty() {
                write!(out, "{}", self.eol)?;
            }
            for l in lines {
                write!(out, "{l}{}", self.eol)?;
            }
            return out.flush();
        }
        if failed {
            self.region.leave(out, lines)?;
            write!(out, "\x1b]9;4;2;100\x07")?;
        } else {
            self.region.close(out, lines)?;
            write!(out, "\x1b]9;4;0;0\x07")?;
        }
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(above: &[&str], region: usize) -> Frame {
        Frame {
            above: above.iter().map(|s| s.to_string()).collect(),
            region: (0..region).map(|i| format!("row {i}")).collect(),
            cursor: false,
        }
    }

    fn draw(r: &mut Region, f: &Frame, rows: u16) -> String {
        let mut out = Vec::new();
        r.draw(&mut out, f, rows, 80).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(
            s.starts_with("\x1b[?2026h") && s.ends_with("\x1b[?2026l"),
            "{s:?}"
        );
        s["\x1b[?2026h\x1b[?25l".len()..s.len() - "\x1b[?2026l".len()].to_string()
    }

    #[test]
    fn second_draw_moves_up_over_the_first() {
        let mut r = Region::new();
        let first = draw(&mut r, &frame(&[], 3), 40);
        assert!(!first.contains("\x1b[3A"));
        let second = draw(&mut r, &frame(&[], 1), 40);
        assert!(second.starts_with("\x1b[3A\r\x1b[2K"), "{second:?}");
        assert!(!first.contains("\x1b[?1049h") && !second.contains("\x1b[?1049h"));
    }

    #[test]
    fn above_goes_before_region() {
        let mut r = Region::new();
        let s = draw(&mut r, &frame(&["kept"], 1), 40);
        assert!(
            s.ends_with("kept\x1b[K\r\n\x1b[2Krow 0\x1b[K\r\n\x1b[J"),
            "{s:?}"
        );
    }

    #[test]
    fn tall_region_keeps_its_last_rows() {
        let mut r = Region::new();
        let s = draw(&mut r, &frame(&[], 12), 8);
        assert_eq!(s.matches("\r\n").count(), 7);
        assert!(!s.contains("row 4\x1b") && s.contains("row 5\x1b") && s.contains("row 11\x1b"));
        let s = draw(&mut r, &frame(&[], 0), 8);
        assert!(s.starts_with("\x1b[7A"), "{s:?}");
    }

    #[test]
    fn wrapped_line_counts_every_row() {
        let mut r = Region::new();
        let f = Frame {
            above: vec![],
            region: vec!["x".repeat(25), "\x1b[1mshort\x1b[0m".into()],
            cursor: false,
        };
        let mut out = Vec::new();
        r.draw(&mut out, &f, 40, 10).unwrap();
        assert_eq!(r.height, 4);
        r.draw(&mut out, &f, 3, 10).unwrap();
        assert_eq!(r.height, 1);
    }

    #[test]
    fn a_narrower_terminal_erases_the_rows_its_lines_rewrapped_onto() {
        // At 50 wide each 100-column line re-wraps onto two rows, so the way up is four.
        let mut r = Region::new();
        let wide = "x".repeat(100);
        let f = Frame {
            above: Vec::new(),
            region: vec![wide.clone(), wide],
            cursor: false,
        };
        let mut out = Vec::new();
        r.draw(&mut out, &f, 40, 120).unwrap();
        r.resize(50);
        let mut out = Vec::new();
        r.draw(&mut out, &f, 40, 50).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("\x1b[4A"), "{s:?}");
        let mut out = Vec::new();
        r.draw(&mut out, &f, 40, 50).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("\x1b[4A"));
    }

    #[test]
    fn wide_characters_wrap_whole() {
        assert_eq!(rows_of("界界界", 3), 3);
        assert_eq!(rows_of("abc", 3), 1);
        assert_eq!(rows_of("abcd", 3), 2);
        assert_eq!(rows_of("", 3), 1);
    }

    #[test]
    fn too_tall_last_line_keeps_its_end() {
        let mut r = Region::new();
        let f = Frame {
            above: vec![],
            region: vec![":: Proceed with installation? [Y/n]".into()],
            cursor: false,
        };
        let mut out = Vec::new();
        r.draw(&mut out, &f, 4, 10).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.ends_with("? [Y/n]\x1b[K\r\n\x1b[J\x1b[?2026l"), "{s:?}");
        assert_eq!(r.height, 3);
    }

    #[test]
    fn close_erases_and_leave_keeps() {
        let mut r = Region::new();
        draw(&mut r, &frame(&[], 2), 40);
        let mut out = Vec::new();
        r.close(&mut out, &["done".to_string()]).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(
            s.starts_with("\x1b[2A") && s.ends_with("done\x1b[K\r\n\x1b[J\x1b[?25h"),
            "{s:?}"
        );
        assert_eq!(r.height, 0);

        draw(&mut r, &frame(&[], 2), 40);
        let mut out = Vec::new();
        r.leave(&mut out, &["failed".to_string()]).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\x1b[2Kfailed\x1b[K\r\n\x1b[J\x1b[?25h"
        );
    }

    #[test]
    fn raw_plain_painter_ends_lines_with_crlf() {
        let mut p = Painter::new(false, 24, 80).raw();
        let mut out = Vec::new();
        p.line(&mut out, "one").unwrap();
        assert_eq!(out, b"one\r\n");
    }

    #[test]
    fn plain_painter_appends_and_shows_the_prompt_once() {
        let run = Run::new("pacman -S foo", Default::default(), Default::default());
        let s = Styles::resolve(true, crate::config::ColorTheme::Dark, false);
        let mut p = Painter::new(false, 24, 80);
        let mut out = Vec::new();
        p.line(&mut out, "resolving dependencies...").unwrap();
        let idle = vec![":: Proceed with installation? [Y/n]".to_string()];
        for _ in 0..3 {
            p.tick(&mut out, &run, Duration::ZERO, Some(&idle), &s)
                .unwrap();
            p.prompt(&mut out, &idle[0], true).unwrap();
        }
        p.line(&mut out, ":: Proceed with installation? [Y/n] y")
            .unwrap();
        p.close(&mut out, &run, &["end".to_string()]).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "resolving dependencies...\n:: Proceed with installation? [Y/n] y\nend\n"
        );
    }

    #[test]
    fn plain_prompt_echoes_the_answer_as_it_is_typed() {
        let mut p = Painter::new(false, 24, 80);
        let mut out = Vec::new();
        let q = ":: Proceed with installation? [Y/n]";
        p.prompt(&mut out, q, false).unwrap();
        assert!(out.is_empty(), "not shown before pacman waits");
        p.prompt(&mut out, q, true).unwrap();
        p.prompt(&mut out, &format!("{q} n"), false).unwrap();
        p.prompt(&mut out, q, false).unwrap();
        p.prompt(&mut out, &format!("{q} y"), false).unwrap();
        p.line(&mut out, &format!("{q} y")).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{q} n\x08 \x08\x08 \x08 y\n")
        );
    }

    #[test]
    fn a_prompt_gets_a_drawn_cursor_and_the_real_one_stays_below() {
        let mut r = Region::new();
        let mut f = frame(&[], 1);
        f.region.push(":: Proceed? [Y/n] ".into());
        f.cursor = true;
        let s = draw(&mut r, &f, 40);
        assert!(
            s.ends_with("[Y/n] \x1b[7m \x1b[27m\x1b[K\r\n\x1b[J"),
            "{s:?}"
        );
        let s = draw(&mut r, &frame(&[], 1), 40);
        assert!(s.starts_with("\x1b[2A\r\x1b[2K"), "{s:?}");
    }

    #[test]
    fn a_redraw_never_clears_from_the_region_top() {
        let mut r = Region::new();
        draw(&mut r, &frame(&[], 2), 40);
        let s = draw(&mut r, &frame(&[], 2), 40);
        assert!(s.starts_with("\x1b[2A\r\x1b[2K"), "{s:?}");
        let after_up = &s["\x1b[2A\r".len()..];
        assert!(!after_up.starts_with("\x1b[J"), "{s:?}");
    }
}
