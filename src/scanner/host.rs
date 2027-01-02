use super::*;

/// When the running kernel's folder is gone, modules not already loaded cannot load.
pub(super) const MODULES_DIR: &str = "/usr/lib/modules";

pub fn distro() -> Distro {
    let read = |path| std::fs::read_to_string(path).ok();
    let text = read("/etc/os-release").or_else(|| read("/usr/lib/os-release"));
    Distro::of(&text.unwrap_or_default(), binary_on_path)
}

pub(super) const OSRELEASE: &str = "/proc/sys/kernel/osrelease";

/// Only the caller's own processes: others are unreadable without privilege, and the screens say
/// so.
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

pub fn own_units() -> Vec<String> {
    crate::analyzer::services::own_units(std::process::id(), |pid| {
        let read = |file: &str| std::fs::read_to_string(format!("/proc/{pid}/{file}")).ok();
        let status = read("status")?;
        let parent = status.lines().find_map(|l| l.strip_prefix("PPid:"))?;
        Some((parent.trim().parse().ok()?, read("cgroup")?))
    })
}

/// Read live, since a scan can predate the update. Also names the stale ones left out: a restart
/// would end the session or paclens, or they are apps.
pub fn restartable_units() -> (Vec<crate::analyzer::StaleUnit>, Vec<String>) {
    let own = own_units();
    let (units, kept): (Vec<_>, Vec<_>) = crate::analyzer::stale_units(&find_stale_processes().0)
        .into_iter()
        .partition(|u| u.restart_command().is_some() && !own.contains(&u.unit));
    (units, kept.into_iter().map(|u| u.unit).collect())
}

/// Unreadable folders are skipped: paclens does not elevate to look at configs. Symlinks are not
/// followed, or it could loop.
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

pub fn pacman_log() -> String {
    use crate::cli::history::{TAIL_BYTES, pacman_log_path, read_tail};
    read_tail(pacman_log_path(), TAIL_BYTES).unwrap_or_default()
}

pub fn pacman_log_mark() -> String {
    log_mark(crate::cli::history::pacman_log_path())
}

pub(super) fn log_mark(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map_or_else(|_| String::new(), |m| format!("{}:{}", m.ino(), m.len()))
}

/// `None` when the log was replaced or cut since: nothing says then what is new.
pub fn pacman_log_after(mark: &str) -> Option<String> {
    log_after(crate::cli::history::pacman_log_path(), mark)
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

/// The graph cannot see a running program: a desktop session reads as "likely safe". Not being able
/// to look is a reason too.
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
