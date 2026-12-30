//! The update log writer (design §11): a per-day, append-only
//! record of every update session at `~/.local/share/paclens/logs/YYYY-MM-DD.log`.
//!
//! Separate from the tracing log: this file is the user-facing audit trail of
//! what paclens executed and how it exited, in the spec's fixed line format.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use chrono::{DateTime, Timelike, Utc};
use directories::ProjectDirs;

use super::record::{Asked, PREFIX, Record};

/// Older days go once all of them together are larger than this.
const MOST_BYTES: u64 = 5 * 1024 * 1024;

pub struct UpdateLog {
    file: File,
    path: PathBuf,
    /// Who the run is for: a caller that knows more than the command line
    /// says so before the run.
    pub asked: Asked,
    pub started: DateTime<Utc>,
    /// Where pacman's log ended before the run.
    pub(super) mark: String,
    /// The run's line, written when the log closes: until then a caller can
    /// add what only it knows.
    pub record: Option<Record>,
}

impl Drop for UpdateLog {
    fn drop(&mut self) {
        if let Some(record) = self.record.take() {
            match serde_json::to_string(&record) {
                Ok(json) => self.line(&format!("{PREFIX}{json}")),
                Err(err) => tracing::warn!(?err, "no record of this run"),
            }
        }
        if let Some(dir) = self.path.parent() {
            prune(dir, &self.path, MOST_BYTES);
        }
    }
}

impl UpdateLog {
    /// Open (append, create) today's update log in the default XDG data dir.
    pub fn open_default() -> anyhow::Result<Self> {
        let dir = Self::default_dir()
            .ok_or_else(|| anyhow!("could not determine the data directory for this platform"))?;
        Self::open_in(&dir)
    }

    /// Open (append, create) today's update log in `dir`. The injectable seam:
    /// tests point this at a temp dir.
    pub fn open_in(dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create log directory: {}", dir.display()))?;
        let path = dir.join(format!("{}.log", Utc::now().format("%Y-%m-%d")));
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("failed to open update log: {}", path.display()))?;
        // What was asked and why is nobody else's to read. Best effort: a
        // folder that is not ours keeps its mode.
        let private = std::fs::Permissions::from_mode;
        let _ = std::fs::set_permissions(dir, private(0o700));
        let _ = file.set_permissions(private(0o600));
        prune(dir, &path, MOST_BYTES);
        Ok(UpdateLog {
            file,
            path,
            asked: Asked::here(),
            started: Utc::now(),
            mark: crate::scanner::pacman_log_mark(),
            record: None,
        })
    }

    /// The first line of a run. Its record carries the same second.
    pub fn start(&mut self) {
        let now = Utc::now();
        self.started = now.with_nanosecond(0).unwrap_or(now);
        self.stamped(self.started, "update session started");
        // Said now as well: a run that is killed has no record.
        if let Some(who) = self.asked.who() {
            self.line(&format!("asked for — {who}"));
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The newest update log on disk, if any session ever ran (for the TUI's
    /// `L` log viewer). Update logs are named `YYYY-MM-DD.log`, so the lexical
    /// maximum is the newest.
    pub fn latest_path() -> Option<PathBuf> {
        Self::latest_in(&Self::default_dir()?)
    }

    /// Where [`UpdateLog::open_default`] writes.
    pub fn default_dir() -> Option<PathBuf> {
        // A test must never write into the log of the machine it runs on.
        if cfg!(test) {
            return Some(std::env::temp_dir().join("paclens-test-logs"));
        }
        Some(
            ProjectDirs::from("", "", "paclens")?
                .data_dir()
                .join("logs"),
        )
    }

    fn latest_in(dir: &Path) -> Option<PathBuf> {
        let entries = std::fs::read_dir(dir).ok()?;
        entries
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.ends_with(".log") && !n.starts_with("paclens-"))
            .max()
            .map(|name| dir.join(name))
    }

    /// Append one spec-format line: `[<UTC timestamp> INFO] <msg>`. Best-effort:
    /// a failed write must never abort a running update, so it is only traced.
    pub fn line(&mut self, msg: &str) {
        self.stamped(Utc::now(), msg);
    }

    /// In one write, so two runs never mix within a line.
    fn stamped(&mut self, at: DateTime<Utc>, msg: &str) {
        let line = format!("[{} INFO] {msg}\n", at.format("%Y-%m-%dT%H:%M:%SZ"));
        // Another paclens may be cutting the file. Held only for the write.
        let locked = self.file.lock();
        if let Err(err) = self.file.write_all(line.as_bytes()) {
            tracing::warn!(?err, "failed to write to the update log");
        }
        if locked.is_ok() {
            let _ = self.file.unlock();
        }
    }
}

/// Is this the name of one day's update log?
fn is_day(name: &str) -> bool {
    name.strip_suffix(".log")
        .is_some_and(|day| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok())
}

/// Delete the oldest days until the rest fits in `most`. `today` is never
/// deleted: when it is too large by itself, its older part goes.
fn prune(dir: &Path, today: &Path, most: u64) {
    let mut days: Vec<(PathBuf, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(is_day))
        .filter_map(|e| Some((e.path(), e.metadata().ok().filter(|m| m.is_file())?.len())))
        .collect();
    days.sort();
    let mut total: u64 = days.iter().map(|(_, size)| size).sum();
    for (path, size) in days.iter().filter(|(path, _)| path != today) {
        if total <= most {
            return;
        }
        match std::fs::remove_file(path) {
            Ok(()) => total -= size,
            Err(err) => tracing::warn!(?err, "an old update log stays"),
        }
    }
    if days
        .iter()
        .any(|(path, size)| path == today && *size > most)
        && let Err(err) = keep_end(today, most)
    {
        tracing::warn!(?err, "today's update log stays too large");
    }
}

/// Cut a log larger than `most` to the whole lines of its last half `most`. In
/// place, as another run may have it open, and under the lock its writes take.
fn keep_end(path: &Path, most: u64) -> std::io::Result<()> {
    // Closing the file unlocks it.
    let mut file = OpenOptions::new().read(true).append(true).open(path)?;
    file.lock()?;
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    if text.len() as u64 <= most {
        return Ok(());
    }
    let from = text.len() - most as usize / 2;
    let line = text[from..].iter().position(|b| *b == b'\n');
    let end = &text[line.map_or(text.len(), |i| from + i + 1)..];
    file.set_len(0)?;
    file.write_all(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paclens-log-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn creates_a_per_day_log_file_and_writes_spec_format_lines() {
        let dir = sandbox("create");
        let mut log = UpdateLog::open_in(&dir).unwrap();
        log.line("update session started");

        let expected = dir.join(format!("{}.log", Utc::now().format("%Y-%m-%d")));
        assert_eq!(log.path(), expected);
        let text = std::fs::read_to_string(&expected).unwrap();
        assert!(
            text.contains(" INFO] update session started"),
            "bad line: {text}"
        );
        assert!(text.starts_with('['), "missing timestamp bracket: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn latest_in_picks_the_newest_update_log_and_ignores_tracing_logs() {
        let dir = sandbox("latest");
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "2026-07-01.log",
            "2026-07-04.log",
            "2026-07-02.log",
            "paclens-2026-07-05-120000.log", // tracing log, not an update log
        ] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        assert_eq!(UpdateLog::latest_in(&dir), Some(dir.join("2026-07-04.log")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_log_is_private_and_its_oldest_days_go_first() {
        let dir = sandbox("private");
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let names = ["2026-07-01.log", "2026-07-02.log", "paclens-2026-07-05.log"];
        for name in names {
            std::fs::write(dir.join(name), "12345678").unwrap();
        }
        let today = dir.join(format!("{}.log", Utc::now().format("%Y-%m-%d")));
        std::fs::write(&today, "x").unwrap();
        std::fs::set_permissions(&today, std::fs::Permissions::from_mode(0o644)).unwrap();
        let log = UpdateLog::open_in(&dir).unwrap();
        assert_eq!((mode(&dir), mode(log.path())), (0o700, 0o600));
        assert!(names.iter().all(|n| dir.join(n).exists()), "all of it fits");

        prune(&dir, &today, 10);
        assert!(!dir.join(names[0]).exists());
        assert!(dir.join(names[1]).exists() && dir.join(names[2]).exists());
        prune(&dir, &today, 1);
        assert!(today.exists() && dir.join(names[2]).exists());
        assert!(!dir.join(names[1]).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cap_holds_after_writing_even_for_today_alone() {
        let dir = sandbox("cap");
        let mut log = UpdateLog::open_in(&dir).unwrap();
        let path = log.path().to_path_buf();
        for i in 0..6 {
            log.line(&format!("{i}{}", "x".repeat(1024 * 1024)));
        }
        log.record = Some(Record::refused(log.started, log.asked.clone(), "last"));
        drop(log);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.len() as u64 <= MOST_BYTES, "{}", text.len());
        assert!(text.starts_with('[') && text.contains("\"last\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_writers_and_a_small_cap_lose_no_line() {
        let dir = sandbox("two");
        let write = |name: &str| {
            let mut log = UpdateLog::open_in(&dir).unwrap();
            for i in 0..2000 {
                log.line(&format!("{name} {i}"));
                prune(&dir, &log.path, 4096);
            }
            log.path.clone()
        };
        let path = std::thread::scope(|s| {
            s.spawn(|| write("a"));
            write("b")
        });
        // The cut takes the oldest lines, so what is left has no gap.
        let text = std::fs::read_to_string(path).unwrap();
        let mut last = std::collections::HashMap::new();
        for line in text.lines() {
            let (_, said) = line.split_once(" INFO] ").unwrap();
            let (name, i) = said.split_once(' ').unwrap();
            let i: u32 = i.parse().unwrap();
            if let Some(before) = last.insert(name.to_string(), i) {
                assert_eq!(i, before + 1, "{name}");
            }
        }
        assert!(!last.is_empty() && last.values().all(|i| *i == 1999));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_and_a_cut_wait_for_the_lock() {
        let dir = sandbox("lock");
        let mut log = UpdateLog::open_in(&dir).unwrap();
        log.line(&"x".repeat(100));
        let path = log.path.clone();
        let size = || std::fs::metadata(&path).unwrap().len();
        let wait = || std::thread::sleep(std::time::Duration::from_millis(200));
        let other = File::open(&path).unwrap();
        let full = size();

        other.lock().unwrap();
        std::thread::scope(|s| {
            s.spawn(|| keep_end(&path, 50).unwrap());
            wait();
            assert_eq!(size(), full, "cut under another's lock");
            other.unlock().unwrap();
        });
        assert_eq!(size(), 0);

        other.lock().unwrap();
        std::thread::scope(|s| {
            s.spawn(|| log.line("late"));
            wait();
            assert_eq!(size(), 0, "written under another's lock");
            other.unlock().unwrap();
        });
        assert!(size() > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_leaves_one_line_when_the_log_closes() {
        let dir = sandbox("record");
        let mut log = UpdateLog::open_in(&dir).unwrap();
        let path = log.path().to_path_buf();
        log.start();
        let started = log.started;
        log.record = Some(Record::refused(started, log.asked.clone(), "no"));
        assert!(!std::fs::read_to_string(&path).unwrap().contains(PREFIX));
        drop(log);
        let text = std::fs::read_to_string(&path).unwrap();
        let (_, json) = text.split_once(PREFIX).unwrap();
        let record: Record = serde_json::from_str(json.trim()).unwrap();
        assert_eq!((record.started, record.result.as_str()), (started, "no"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn latest_in_is_none_for_missing_or_empty_dir() {
        let dir = sandbox("latest-empty");
        assert_eq!(UpdateLog::latest_in(&dir), None); // dir doesn't exist
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(UpdateLog::latest_in(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopening_appends_instead_of_truncating() {
        let dir = sandbox("append");
        UpdateLog::open_in(&dir).unwrap().line("first session");
        UpdateLog::open_in(&dir).unwrap().line("second session");

        let path = dir.join(format!("{}.log", Utc::now().format("%Y-%m-%d")));
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("first session"));
        assert!(text.contains("second session"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
