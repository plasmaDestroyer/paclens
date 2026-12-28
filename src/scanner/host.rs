use super::*;

/// Where a kernel's modules live. Gone means the running kernel's were
/// removed by an upgrade — anything not already loaded cannot load (#3).
pub(super) const MODULES_DIR: &str = "/usr/lib/modules";

/// `uname -r` without a subprocess.
pub(super) const OSRELEASE: &str = "/proc/sys/kernel/osrelease";

/// Processes still mapping files an upgrade deleted (#4).
///
/// Reads `/proc/<pid>/maps` and `/proc/<pid>/cgroup` directly rather than
/// depending on `lsof` or `needrestart`. Another user's processes are not
/// readable without privilege, and paclens does not take any to look — so
/// this sees the caller's own processes, and the surfaces say so rather than
/// implying the machine was searched.
///
/// ponytail: reads each `maps` file whole and stops at the first mapping that
/// matters — one finding per process is all the report uses.
pub(super) fn find_stale_processes() -> (Vec<crate::analyzer::services::StaleProcess>, bool) {
    use crate::analyzer::services::{StaleProcess, mapping_matters, unit_from_cgroup};

    let Ok(entries) = std::fs::read_dir("/proc") else {
        return (Vec::new(), false);
    };
    let mut checked = false;
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue; // /proc carries plenty that is not a process
        };
        let dir = entry.path();
        // Unreadable: another user's, or gone between the listing and here.
        let Ok(maps) = std::fs::read_to_string(dir.join("maps")) else {
            continue;
        };
        checked = true;
        // The first mapping that matters is all the report uses: one file
        // names the reason, and the rest of a process's maps say the same
        // thing.
        let Some(file) = maps.lines().find_map(|line| {
            let line = line.strip_suffix(" (deleted)")?;
            let mut fields = line.split_whitespace();
            let perms = fields.nth(1)?;
            let path = fields.nth(3)?;
            mapping_matters(perms, path).then(|| path.to_string())
        }) else {
            continue;
        };
        let comm = std::fs::read_to_string(dir.join("comm"))
            .map(|c| c.trim().to_string())
            .unwrap_or_default();
        let (unit, scope) = std::fs::read_to_string(dir.join("cgroup"))
            .ok()
            .and_then(|c| unit_from_cgroup(&c))
            .map_or((None, None), |(u, s)| (Some(u), Some(s)));
        out.push(StaleProcess {
            pid,
            comm,
            unit,
            scope,
            file,
        });
    }
    (out, checked)
}

/// The units paclens itself runs inside.
pub fn own_units() -> Vec<String> {
    crate::analyzer::services::own_units(std::process::id(), |pid| {
        let read = |file: &str| std::fs::read_to_string(format!("/proc/{pid}/{file}")).ok();
        let status = read("status")?;
        let parent = status.lines().find_map(|l| l.strip_prefix("PPid:"))?;
        Some((parent.trim().parse().ok()?, read("cgroup")?))
    })
}

/// Services of this user that can be restarted now, read live since a scan
/// can predate the update; and the names of the stale ones left out, because
/// a restart would end the session or paclens itself, or they are apps.
pub fn restartable_units() -> (Vec<crate::analyzer::StaleUnit>, Vec<String>) {
    let own = own_units();
    let (units, kept): (Vec<_>, Vec<_>) = crate::analyzer::stale_units(&find_stale_processes().0)
        .into_iter()
        .partition(|u| u.restart_command().is_some() && !own.contains(&u.unit));
    (units, kept.into_iter().map(|u| u.unit).collect())
}

/// Walk the config dirs for `.pacnew` / `.pacsave` leftovers (#2).
///
/// Bounded rather than unlimited: `/etc` is shallow, and a runaway walk of a
/// bind-mounted tree would turn a scan into a chore. Unreadable directories
/// are skipped silently — several under `/etc` are root-only by design, and
/// paclens does not elevate to look at configs.
///
/// ponytail: std::fs recursion, no walkdir dependency and no `find`
/// subprocess. Symlinked directories are not followed, which is what keeps
/// this from looping.
pub(super) fn find_pacfiles(dirs: &[String]) -> (Vec<crate::analyzer::pacfiles::PacFile>, bool) {
    use crate::analyzer::pacfiles::{PacFile, PacFileKind};
    const MAX_DEPTH: usize = 8;

    fn walk(dir: &Path, depth: usize, out: &mut Vec<PacFile>, complete: &mut bool) {
        if depth > MAX_DEPTH {
            *complete = false;
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            *complete = false;
            return;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                *complete = false;
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                *complete = false;
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                walk(&path, depth + 1, out, complete);
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let found = if name.ends_with(".pacnew") {
                PacFileKind::Pacnew
            } else if name.ends_with(".pacsave") {
                PacFileKind::Pacsave
            } else {
                continue;
            };
            let modified_secs = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            out.push(PacFile {
                path: path.to_string_lossy().into_owned(),
                kind: found,
                modified_secs,
            });
        }
    }

    let mut out = Vec::new();
    let mut complete = !dirs.is_empty();
    for dir in dirs {
        walk(Path::new(dir), 0, &mut out, &mut complete);
    }
    (out, complete)
}

/// The running kernel, as two facts read from the system. Whether they add up
/// to "reboot required" is the analyzer's call (P5) — this only measures, the
/// way it measures cache sizes.
pub fn read_running_kernel() -> Option<crate::analyzer::kernel::RunningKernel> {
    let release = std::fs::read_to_string(OSRELEASE).ok()?.trim().to_string();
    if release.is_empty() {
        return None;
    }
    let modules_present = Path::new(MODULES_DIR).join(&release).is_dir();
    // An unreadable log or boot time finds nothing rather than guessing.
    let updated = boot_time()
        .map(|boot| {
            let nvidia = Path::new("/sys/module/nvidia").is_dir();
            crate::analyzer::kernel::updated_since(&pacman_log(), boot, &release, nvidia)
        })
        .unwrap_or_default();
    Some(crate::analyzer::kernel::RunningKernel {
        release,
        modules_present,
        updated,
    })
}

pub fn boot_time() -> Option<DateTime<chrono::FixedOffset>> {
    crate::analyzer::kernel::boot_time(&std::fs::read_to_string("/proc/stat").ok()?)
}

/// The end of pacman's log, or nothing when it cannot be read.
pub fn pacman_log() -> String {
    use crate::cli::history::{PACMAN_LOG, TAIL_BYTES, read_tail};
    read_tail(Path::new(PACMAN_LOG), TAIL_BYTES).unwrap_or_default()
}

/// Where pacman's log ends now, for [`pacman_log_after`].
pub fn pacman_log_mark() -> String {
    log_mark(Path::new(crate::cli::history::PACMAN_LOG))
}

pub(super) fn log_mark(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map_or_else(|_| String::new(), |m| format!("{}:{}", m.ino(), m.len()))
}

/// What pacman logged since `mark`. `None` when the log was replaced or cut
/// since: nothing says then what is new.
pub fn pacman_log_after(mark: &str) -> Option<String> {
    log_after(Path::new(crate::cli::history::PACMAN_LOG), mark)
}

pub(super) fn log_after(path: &Path, mark: &str) -> Option<String> {
    use std::{io::Read, io::Seek, os::unix::fs::MetadataExt};
    let (inode, from) = mark.split_once(':')?;
    let from = from.parse().ok()?;
    let mut log = std::fs::File::open(path).ok()?;
    let now = log.metadata().ok()?;
    if now.ino().to_string() != inode || now.len() < from {
        return None;
    }
    log.seek(std::io::SeekFrom::Start(from)).ok()?;
    let mut new = Vec::new();
    log.read_to_end(&mut new).ok()?;
    Some(String::from_utf8_lossy(&new).into_owned())
}

/// What a run is compared with once it is over: did it change packages, and
/// is a reboot due that was not before?
#[derive(PartialEq, Eq)]
pub struct Before {
    pub(super) db: Option<std::time::SystemTime>,
    pub(super) updated: Vec<String>,
}

impl Before {
    pub fn now() -> Self {
        Self {
            db: cache::pacman_db_mtime(),
            updated: read_running_kernel().map_or_else(Vec::new, |k| k.updated),
        }
    }
    pub fn packages_changed(&self) -> bool {
        self.db != cache::pacman_db_mtime()
    }
    /// Does this run make a reboot due? One that already was is old news.
    pub fn reboot_is_new(&self, kernel: &crate::analyzer::kernel::RunningKernel) -> bool {
        !kernel.updated.is_empty() && kernel.updated != self.updated
    }
}

/// Why `name` must not be removed right now: one of its programs is running
/// (#48). The graph cannot see this: a desktop session nothing depends on
/// reads as "likely safe". Not being able to look is a reason too.
pub fn in_use(runner: &dyn CommandRunner, name: &str) -> Option<String> {
    in_use_at(runner, name, Path::new("/proc"))
}

pub(super) fn in_use_at(
    runner: &dyn CommandRunner,
    name: &str,
    proc_root: &Path,
) -> Option<String> {
    let files = runner.run("pacman", &["-Ql", name]).ok();
    let (Some(files), Ok(entries)) = (
        files.filter(|out| out.exit_code == 0),
        std::fs::read_dir(proc_root),
    ) else {
        return Some(format!("{name} stays: cannot tell whether it is running"));
    };
    let owned: std::collections::HashSet<&str> = files
        .stdout
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(_, path)| path))
        .collect();
    entries.flatten().find_map(|entry| {
        let dir = entry.path();
        // Another user's `exe` cannot be read; the command line can.
        let program = std::fs::read_link(dir.join("exe"))
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|_| std::fs::read_to_string(dir.join("cmdline")))
            .ok()?;
        let program = program.split('\0').next()?.trim_end_matches(" (deleted)");
        owned
            .contains(program)
            .then(|| format!("{name} stays: {program} is running"))
    })
}

// Btrfs subvolumes can have distinct st_dev values on one backing device.
pub(super) fn volume_space(runner: &dyn CommandRunner, path: &str) -> Option<(u64, String)> {
    let df = runner
        .run("df", &["-B1", "--output=source,avail", "--", path])
        .ok()?;
    let mut lines = df.stdout.lines();
    lines.next()?;
    let (source, avail) = lines.next()?.trim().rsplit_once(char::is_whitespace)?;
    (df.exit_code == 0 && lines.next().is_none())
        .then_some((avail.parse().ok()?, source.trim_end().to_owned()))
}
