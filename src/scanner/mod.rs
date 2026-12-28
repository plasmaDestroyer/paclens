//! Scan orchestration and the scan cache.
//!
//! Detects available providers, runs them concurrently on scoped threads
//! (one lane each for pacman, the AUR, flatpak, cargo and `du`), assembles a
//! `ScanResult`, and persists it to the cache ([`cache`]). Never analyzes
//! data (design §6).

pub mod cache;

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use crate::config::Config;
use crate::model::{
    CacheSizes, FlatpakScope, Package, PendingUpdate, SCHEMA_VERSION, ScanResult, Source, SourceId,
    SourceKind,
};
use crate::providers::aur;
use crate::providers::flatpak::FlatpakProvider;
use crate::providers::pacman::{self, PacmanProvider};
use crate::providers::simple::{SIMPLE, SimpleSource};
use crate::providers::{CommandRunner, binary_on_path};

use crate::model::PACMAN_CACHE_DIR;
/// Where a kernel's modules live. Gone means the running kernel's were
/// removed by an upgrade — anything not already loaded cannot load (#3).
const MODULES_DIR: &str = "/usr/lib/modules";
/// `uname -r` without a subprocess.
const OSRELEASE: &str = "/proc/sys/kernel/osrelease";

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
fn find_stale_processes() -> (Vec<crate::analyzer::services::StaleProcess>, bool) {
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

/// Commands installed by more than one source, and which copy `PATH` runs
/// (#18). A copy counts only when its source vouches for it — the tool's
/// own inventory, a brew link into its Cellar, a rustup proxy — never for
/// sitting in a directory; one `pacman -Qo` says which `/usr/bin` namesakes
/// pacman owns.
fn find_shadows(
    runner: &dyn CommandRunner,
    home: Option<&Path>,
    packages: &[crate::model::Package],
    pacman_present: bool,
    failures: &mut std::collections::HashSet<SourceId>,
) -> Vec<crate::analyzer::shadows::Shadow> {
    use crate::analyzer::shadows::{BinDir, cellar_formula, find, parse_owners};
    use std::os::unix::fs::MetadataExt;
    let exec = executable_in;
    let real = |d: PathBuf| std::fs::canonicalize(&d).unwrap_or(d);
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let under = |p: &str| home.map(|h| h.join(p));
    let names = |d: &Path| -> Vec<String> {
        std::fs::read_dir(d)
            .map(|es| {
                es.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    // What a source's inventory says it put on PATH: `(command, package)`.
    let declared = |source: &str| -> Vec<(String, Option<String>)> {
        packages
            .iter()
            .filter(|p| p.source_id.as_str() == source)
            .flat_map(|p| p.provides.iter().map(|b| (b.clone(), Some(p.name.clone()))))
            .collect()
    };
    let mut dirs: Vec<BinDir> = Vec::new();
    // ponytail: env and default locations only, not `go env` / `brew
    // --prefix`; a relocated install without its variable set is missed.
    if let Some(dir) = env("CARGO_HOME")
        .or_else(|| under(".cargo"))
        .map(|c| c.join("bin"))
    {
        // rustup's proxies are links (or hard links) to rustup itself.
        let id = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        let rustup = id(&dir.join("rustup"));
        let proxies = names(&dir)
            .into_iter()
            .filter(|b| b != "rustup" && rustup.is_some() && id(&dir.join(b)) == rustup)
            .map(|b| (b, None))
            .collect();
        let dir = real(dir);
        dirs.push(BinDir {
            source: "rustup".to_string(),
            dir: dir.clone(),
            bins: proxies,
        });
        dirs.push(BinDir {
            source: "cargo".to_string(),
            dir,
            bins: declared("cargo"),
        });
    }
    if let Some(dir) = env("HOMEBREW_PREFIX")
        .or_else(|| Some(PathBuf::from("/home/linuxbrew/.linuxbrew")))
        .map(|p| p.join("bin"))
    {
        let bins = names(&dir)
            .into_iter()
            .filter_map(|b| {
                let formula = cellar_formula(&std::fs::read_link(dir.join(&b)).ok()?)?;
                Some((b, Some(formula)))
            })
            .collect();
        dirs.push(BinDir {
            source: "brew".to_string(),
            dir: real(dir),
            bins,
        });
    }
    let gobin =
        env("GOBIN").or_else(|| env("GOPATH").or_else(|| under("go")).map(|g| g.join("bin")));
    let uvbin = env("UV_TOOL_BIN_DIR")
        .or_else(|| env("XDG_BIN_HOME"))
        .or_else(|| under(".local/bin"));
    for (source, dir) in [("gobin", gobin), ("uv", uvbin)] {
        if let Some(dir) = dir {
            dirs.push(BinDir {
                source: source.to_string(),
                dir: real(dir),
                bins: declared(source),
            });
        }
    }
    for d in &mut dirs {
        let dir = d.dir.clone();
        d.bins.retain(|(b, _)| exec(&dir, b));
    }
    let usr: Vec<String> = dirs
        .iter()
        .flat_map(|d| d.bins.iter().map(|(b, _)| b.clone()))
        .filter(|b| exec(Path::new("/usr/bin"), b))
        .map(|b| format!("/usr/bin/{b}"))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let owned = if pacman_present && !usr.is_empty() {
        let args: Vec<&str> = std::iter::once("-Qo")
            .chain(usr.iter().map(String::as_str))
            .collect();
        match runner.run(pacman::PACMAN_BIN, &args) {
            Ok(out) => {
                let (owners, complete) =
                    parse_owners(&usr, &out.stdout, &out.stderr, out.exit_code);
                if !complete {
                    failures.insert(SourceId::pacman());
                    tracing::warn!(
                        code = out.exit_code,
                        "incomplete pacman -Qo ownership lookup"
                    );
                }
                owners
            }
            Err(err) => {
                failures.insert(SourceId::pacman());
                tracing::warn!(error=%err,"pacman -Qo ownership lookup failed");
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    find(&dirs, &owned, &reader_path(), exec)
}

fn executable_in(dir: &Path, bin: &str) -> bool {
    !bin.contains('/') && crate::providers::is_executable(&dir.join(bin))
}

fn reader_path() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|path| search_dirs(&path))
        .unwrap_or_default()
}

fn search_dirs(path: &std::ffi::OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path)
        .filter_map(|dir| {
            let dir = if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir.as_path()
            };
            std::fs::canonicalize(dir).ok()
        })
        .collect()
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
fn find_pacfiles(dirs: &[String]) -> (Vec<crate::analyzer::pacfiles::PacFile>, bool) {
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

fn log_mark(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map_or_else(|_| String::new(), |m| format!("{}:{}", m.ino(), m.len()))
}

/// What pacman logged since `mark`. `None` when the log was replaced or cut
/// since: nothing says then what is new.
pub fn pacman_log_after(mark: &str) -> Option<String> {
    log_after(Path::new(crate::cli::history::PACMAN_LOG), mark)
}

fn log_after(path: &Path, mark: &str) -> Option<String> {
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
    db: Option<std::time::SystemTime>,
    updated: Vec<String>,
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

/// Who holds pacman's lock, read live (#5). Never part of a scan: a lock lasts
/// seconds, a cached scan up to an hour, and a cached "locked" would block an
/// update for nothing. The analyzer decides what the facts mean.
///
/// ponytail: walks every process's `fd` directory; only the caller's own are
/// readable, so this costs a few ms and runs only when the lock exists. The
/// path is the default `DBPath`; a custom one goes unseen and pacman reports
/// the lock itself, as before — read `pacman-conf DBPath` if that matters.
pub fn probe_db_lock() -> crate::analyzer::dblock::DbLock {
    probe_db_lock_at(
        Path::new(crate::analyzer::dblock::LOCK_PATH),
        Path::new("/proc"),
    )
}

/// Why `name` must not be removed right now: one of its programs is running
/// (#48). The graph cannot see this: a desktop session nothing depends on
/// reads as "likely safe". Not being able to look is a reason too.
pub fn in_use(runner: &dyn CommandRunner, name: &str) -> Option<String> {
    in_use_at(runner, name, Path::new("/proc"))
}

fn in_use_at(runner: &dyn CommandRunner, name: &str, proc_root: &Path) -> Option<String> {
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

/// [`probe_db_lock`] against any lock path and `/proc` tree: the seam the
/// tests use. A read that fails for any reason but the process exiting
/// counts as not seeing, never as "nothing there" — a failed look must not
/// come out as "likely stale".
fn probe_db_lock_at(lock: &Path, proc_root: &Path) -> crate::analyzer::dblock::DbLock {
    use crate::analyzer::dblock::{DbLock, LockProc, verdict};
    // Only "no such file" is free: a failed stat is a look that did not
    // happen, and must not let an update start.
    match std::fs::symlink_metadata(lock) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return DbLock::Free,
        Err(_) => return DbLock::Unknown,
        Ok(_) => {}
    }
    // hidepid hides other users' processes, pid 1 among them. A container
    // shows its own pid 1 and nothing outside: every process is seen only
    // from the host's pid namespace, whose inode is fixed (PROC_PID_INIT_INO).
    let mut visible = std::fs::read_to_string(proc_root.join("1/comm")).is_ok()
        && std::fs::read_link(proc_root.join("self/ns/pid"))
            .is_ok_and(|ns| ns == Path::new("pid:[4026531836]"));
    let mut procs = Vec::new();
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return verdict(!gone(lock), false, &procs);
    };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        let dir = entry.path();
        let comm = match std::fs::read_to_string(dir.join("comm")) {
            Ok(comm) => comm,
            // Exited between the listing and here: nothing to see.
            Err(_) if gone(&dir) => continue,
            Err(_) => {
                visible = false;
                continue;
            }
        };
        // An `(deleted)` target is an old lock, not this one.
        let holds = std::fs::read_dir(dir.join("fd")).is_ok_and(|fds| {
            fds.flatten()
                .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|t| t == lock))
        });
        procs.push(LockProc {
            pid,
            // Any process may name itself anything; it is printed.
            comm: comm.trim().chars().filter(|c| !c.is_control()).collect(),
            holds,
        });
    }
    // Released while we looked: free, not "likely stale".
    verdict(!gone(lock), visible, &procs)
}

/// Only "no such file" means gone: any other failed stat is a look that did
/// not happen, and must never read as a released lock (#5).
fn gone(path: &Path) -> bool {
    matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// The TUI's per-tick check: what `prev` has become, or `None` when nothing
/// worth a probe changed. One stat per tick (two while a holder is named: the
/// lock and its `/proc/<pid>`); a full probe only when a lock appeared, or the
/// process named as its holder exited — a crashed pacman must not leave "wait
/// for it" on screen.
pub fn recheck_db_lock(
    prev: &crate::analyzer::dblock::DbLock,
) -> Option<crate::analyzer::dblock::DbLock> {
    recheck_db_lock_at(
        prev,
        Path::new(crate::analyzer::dblock::LOCK_PATH),
        Path::new("/proc"),
    )
}

fn recheck_db_lock_at(
    prev: &crate::analyzer::dblock::DbLock,
    lock: &Path,
    proc_root: &Path,
) -> Option<crate::analyzer::dblock::DbLock> {
    use crate::analyzer::dblock::DbLock;
    // A lock taken after the last look (pacman started in another
    // terminal) shows up on the next tick, not the next scan.
    if !prev.is_locked() {
        return (!gone(lock)).then(|| probe_db_lock_at(lock, proc_root));
    }
    if gone(lock) {
        return Some(DbLock::Free);
    }
    match prev {
        DbLock::Held { pid, .. } if gone(&proc_root.join(pid.to_string())) => {
            Some(probe_db_lock_at(lock, proc_root))
        }
        _ => None,
    }
}

/// Return a usable `ScanResult`: a fresh cache hit when possible, otherwise a
/// new scan that is then written back to the cache.
///
/// `refresh` forces a re-scan. A failed cache write is logged but non-fatal —
/// the in-memory result is still returned (design §11 recovery table).
pub fn load_or_scan(
    runner: &dyn CommandRunner,
    config: &Config,
    refresh: bool,
    config_path: Option<&Path>,
) -> anyhow::Result<ScanResult> {
    if refresh {
        tracing::info!("--refresh: ignoring cache");
    } else if let Some(scan) = load_cached(config, config_path)? {
        return Ok(scan);
    }
    scan_and_store(runner, config)
}

/// The instant half: a fresh cache hit or `None`. Never runs a subprocess, so
/// the TUI can open on it immediately and scan in the background.
pub fn load_cached(
    config: &Config,
    config_path: Option<&Path>,
) -> anyhow::Result<Option<ScanResult>> {
    let cache = cache::Cache::locate()?;
    if let Some(mut scan) = cache.read()? {
        match cache::staleness(&scan, cache.path(), config, config_path) {
            None => {
                tracing::info!("using cached scan");
                crate::analyzer::shadows::resolve(&mut scan.shadows, &reader_path(), executable_in);
                return Ok(Some(scan));
            }
            Some(reason) => tracing::info!(reason, "cache stale; re-scanning"),
        }
    }
    Ok(None)
}

/// The slow half: run the providers and write the cache. A failed cache write
/// is logged but non-fatal — the in-memory result is still returned
/// (design §11 recovery table).
pub fn scan_and_store(runner: &dyn CommandRunner, config: &Config) -> anyhow::Result<ScanResult> {
    scan_and_store_inner(runner, config, None)
}

/// What a running scan tells its caller.
pub enum Progress {
    /// A lane landed: every source carrying `last_scanned` is real.
    Partial(Box<ScanResult>),
    /// What a source still out is doing.
    Phase(SourceId, Phase),
}

/// What a source's lane is doing. Only what can be counted has a number: an
/// update check is one network call, so it has a name and nothing else (#61).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Packages read so far.
    Reading(usize),
    /// Asking what is out of date.
    Checking,
    /// App data directories measured, out of how many.
    Measuring(usize, usize),
}

/// [`scan_and_store`], reporting partial results as each lane lands.
pub fn scan_and_store_with(
    runner: &dyn CommandRunner,
    config: &Config,
    progress: &dyn Fn(Progress),
) -> anyhow::Result<ScanResult> {
    scan_and_store_inner(runner, config, Some(progress))
}

fn scan_and_store_inner(
    runner: &dyn CommandRunner,
    config: &Config,
    progress: Option<&dyn Fn(Progress)>,
) -> anyhow::Result<ScanResult> {
    let cache = cache::Cache::locate()?;
    let mut scan = scan_inner(runner, config, progress);
    check_npm(&mut scan, runner);
    if scan
        .packages
        .iter()
        .any(|p| scan.capabilities(&p.source_id).dependency_graph)
    {
        scan.pacman_estimate = pacman_estimate(runner, &mut scan);
        scan.cached_archives = archive_names(Path::new(PACMAN_CACHE_DIR)).ok();
    }
    if let Err(err) = cache.write(&scan) {
        tracing::error!(error = %err, "failed to write scan cache; continuing in-memory");
    }
    Ok(scan)
}

// Btrfs subvolumes can have distinct st_dev values on one backing device.
fn volume_space(runner: &dyn CommandRunner, path: &str) -> Option<(u64, String)> {
    let df = runner
        .run("df", &["-B1", "--output=source,avail", "--", path])
        .ok()?;
    let mut lines = df.stdout.lines();
    lines.next()?;
    let (source, avail) = lines.next()?.trim().rsplit_once(char::is_whitespace)?;
    (df.exit_code == 0 && lines.next().is_none())
        .then_some((avail.parse().ok()?, source.trim_end().to_owned()))
}

fn pacman_estimate(
    runner: &dyn CommandRunner,
    scan: &mut ScanResult,
) -> Option<crate::model::UpgradeEstimate> {
    scan.sources
        .iter()
        .find(|s| s.id == SourceId::pacman() && s.accurate_updates && !s.updates_unknown())?;
    let db = std::env::var_os("CHECKUPDATES_DB")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("checkup-db-{}", unsafe { libc::getuid() }))
        });
    let (download_upper_bytes, net_bytes) =
        pacman::upgrade_sizes(runner, db.to_str()?, &mut scan.updates, &scan.packages)?;
    let paths = |key| {
        let out = runner.run("pacman-conf", &[key]).ok()?;
        let mut lines = out.stdout.lines();
        let first = lines.next()?;
        (out.exit_code == 0 && Path::new(first).is_absolute())
            .then(|| (first.to_owned(), lines.next().is_some()))
    };
    let cache = paths("CacheDir");
    let root = paths("RootDir");
    let (cache_free_bytes, cache_source) = cache
        .as_ref()
        .and_then(|(p, _)| volume_space(runner, p))
        .unzip();
    let (root_free_bytes, root_source) = root
        .as_ref()
        .and_then(|(p, _)| volume_space(runner, p))
        .unzip();
    let shared_filesystem = cache_source.zip(root_source).and_then(|(a, b)| {
        (a.starts_with('/') && b.starts_with('/') && !a.contains('�') && !b.contains('�'))
            .then_some(a == b)
    });
    Some(crate::model::UpgradeEstimate {
        download_upper_bytes,
        net_bytes,
        cache_free_bytes,
        root_free_bytes,
        shared_filesystem,
        measured_cache_dir: cache.and_then(|(p, multiple)| multiple.then_some(p)),
    })
}

fn archive_names(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string()
            && name.contains(".pkg.tar")
        {
            match entry.path().metadata() {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
            files.push(name);
        }
    }
    files.sort();
    Ok(files)
}

/// Which sources exist on this machine, without asking any of them anything.
///
/// PATH probes and the config, nothing more: no package lists, no update
/// checks, no network. `paclens update` uses it to build a plan for every
/// source it could run, having been told to update rather than to look
/// (design §13, 2026-09-17).
pub fn detect_sources(runner: &dyn CommandRunner, config: &Config) -> ScanResult {
    let pacman_available = PacmanProvider::new(runner).is_available();
    let flatpak_available = FlatpakProvider::new(runner).is_available();
    let now = Utc::now();
    let aur_helper = aur::detect(&config.general.aur_helper);
    let lanes = Lanes {
        pacman: config.sources.pacman && pacman_available,
        flatpak: config.sources.flatpak && flatpak_available,
        aur: config.sources.aur && config.sources.pacman && pacman_available,
        cargo: config.sources.cargo
            && crate::providers::binary_on_path(crate::providers::cargo::CARGO_BIN),
        simple: simple_mask(|s| (s.enabled)(config) && binary_on_path(s.bin)),
    };
    compose(
        &Parts::default(),
        &ComposeInput {
            now,
            config,
            lanes,
            pacman_available,
            flatpak_available,
            checkupdates_available: crate::providers::binary_on_path(pacman::CHECKUPDATES_BIN),
            cargo_available: lanes.cargo,
            simple_available: lanes.simple,
            aur_helper: &aur_helper,
        },
    )
}

pub fn check_npm(scan: &mut ScanResult, runner: &dyn CommandRunner) {
    if scan
        .sources
        .iter()
        .any(|s| s.kind == SourceKind::Npm && s.available)
    {
        scan.npm_prefix = Some(crate::providers::npm::update_prefix(runner));
    }
}

/// Run every enabled, available provider and assemble a `ScanResult`.
///
/// Detects provider availability on PATH, then delegates to [`assemble`].
///
/// Reports partial results as each lane lands: the TUI opens on the dashboard
/// and fills it in. CLI scans skip building intermediate snapshots.
pub fn scan_with_progress(
    runner: &dyn CommandRunner,
    config: &Config,
    progress: &dyn Fn(Progress),
) -> ScanResult {
    scan_inner(runner, config, Some(progress))
}

fn scan_inner(
    runner: &dyn CommandRunner,
    config: &Config,
    progress: Option<&dyn Fn(Progress)>,
) -> ScanResult {
    let pacman_available = PacmanProvider::new(runner).is_available();
    let flatpak_available = FlatpakProvider::new(runner).is_available();
    let checkupdates = crate::providers::binary_on_path(pacman::CHECKUPDATES_BIN);
    // Cargo's record can exist without cargo on PATH, but nothing could then
    // update or remove what it lists — the source is only meaningful with the
    // tool that owns it.
    let cargo_available = crate::providers::binary_on_path(crate::providers::cargo::CARGO_BIN);
    let simple_available = simple_mask(|s| binary_on_path(s.bin));
    let helper = aur::detect(&config.general.aur_helper);
    // Say so when the config asked for something else. A stale pin is not an
    // error, but silently using a different helper than the one configured is
    // exactly the kind of unexplained behaviour design §2 rules out.
    match &helper {
        aur::HelperChoice::FellBack { configured, to } => tracing::warn!(
            configured = %configured,
            using = %to.bin(),
            "configured AUR helper is not installed; falling back to autodetection"
        ),
        aur::HelperChoice::ConfiguredMissing { configured } => tracing::warn!(
            configured = %configured,
            "configured AUR helper is not installed and no other helper was found"
        ),
        _ => {}
    }
    let home_dir = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    assemble(
        runner,
        config,
        Availability {
            pacman: pacman_available,
            flatpak: flatpak_available,
            checkupdates,
            cargo: cargo_available,
            simple: simple_available,
        },
        helper,
        home_dir.as_deref(),
        progress,
    )
}

/// Cargo's own record of what it installed, if there is one.
///
/// `$CARGO_HOME` wins over `~/.cargo` — a user who moved it has moved the
/// record with it, and reading the default path would report someone else's
/// crates.
fn read_cargo_record(home_dir: Option<&Path>) -> Option<String> {
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| home_dir.map(|h| h.join(".cargo")))?;
    std::fs::read_to_string(cargo_home.join(".crates.toml")).ok()
}

/// Which binaries were found on PATH. Passed in rather than probed, so the
/// whole pipeline is hermetically testable with a mock runner.
#[derive(Debug, Clone, Copy)]
struct Availability {
    pacman: bool,
    flatpak: bool,
    checkupdates: bool,
    cargo: bool,
    /// One bit per row of `providers::simple::SIMPLE`.
    simple: u32,
}

/// One bit per row of the simple-source table that `pick` accepts.
fn simple_mask(pick: impl Fn(&SimpleSource) -> bool) -> u32 {
    SIMPLE
        .iter()
        .enumerate()
        .filter(|(_, s)| pick(s))
        .fold(0, |m, (i, _)| m | (1 << i))
}

/// What the flatpak lane produces: its packages, its updates, and the sizes
/// of the `~/.var/app` profiles it found along the way.
type FlatpakLane = (
    Vec<Package>,
    Vec<PendingUpdate>,
    std::collections::HashMap<String, u64>,
);

/// What one lane has finished.
///
/// Lanes report as they land rather than all at the end, so the dashboard can
/// fill in a row at a time (design §13, 2026-09-09).
enum LaneResult {
    /// Not a result yet: what the lane is doing.
    Phase(SourceId, Phase),
    InventoryError(SourceId, String),
    Error(SourceId, String),
    Pacman(Vec<Package>, Vec<PendingUpdate>),
    /// What every configured repo offers — `pacman -Sl`, local and cheap.
    RepoOffers(Vec<pacman::RepoOffer>, bool),
    Cargo(Vec<Package>, Vec<PendingUpdate>),
    /// A row of the simple-source table has reported.
    Simple(usize, Vec<Package>, Vec<PendingUpdate>),
    Flatpak(FlatpakLane),
    Sizes(CacheSizes),
    /// `pacman -Qm`, which is fast — and which pacman's own package list has
    /// to wait for, since a locally built foreign package belongs to the aur
    /// source and must not be counted twice.
    AurForeign(std::collections::HashSet<String>),
    /// The helper's `-Qua`, which is the slow one.
    AurUpdates(Vec<PendingUpdate>),
}

/// What the lanes have reported so far. `None` means still out.
#[derive(Default)]
struct Parts {
    inventory_errors: std::collections::HashSet<SourceId>,
    errors: std::collections::HashMap<SourceId, String>,
    pacman: Option<(Vec<Package>, Vec<PendingUpdate>)>,
    flatpak: Option<FlatpakLane>,
    cargo: Option<(Vec<Package>, Vec<PendingUpdate>)>,
    /// Simple sources that have reported, by table row.
    simple: std::collections::HashMap<usize, (Vec<Package>, Vec<PendingUpdate>)>,
    offers: Option<Vec<pacman::RepoOffer>>,
    offers_complete: bool,
    sizes: Option<CacheSizes>,
    foreign: Option<std::collections::HashSet<String>>,
    aur_updates: Option<Vec<PendingUpdate>>,
}

/// Which sources are being scanned at all, so "still out" can be told from
/// "never asked for".
#[derive(Clone, Copy)]
struct Lanes {
    pacman: bool,
    aur: bool,
    flatpak: bool,
    cargo: bool,
    simple: u32,
}

impl Parts {
    /// Has pacman's package list settled? It needs `-Qm` as well as `-Qi`:
    /// relabelling moves locally built foreign packages to the aur source, so
    /// counting pacman before that lands would count them twice and then
    /// correct downward.
    fn pacman_done(&self, lanes: Lanes) -> bool {
        !lanes.pacman
            || (self.pacman.is_some()
                && self.offers.is_some()
                && (!lanes.aur || self.foreign.is_some()))
    }
    fn aur_done(&self, lanes: Lanes) -> bool {
        !lanes.aur || (self.pacman_done(lanes) && self.aur_updates.is_some())
    }
    fn flatpak_done(&self, lanes: Lanes) -> bool {
        !lanes.flatpak || self.flatpak.is_some()
    }
    fn cargo_done(&self, lanes: Lanes) -> bool {
        !lanes.cargo || self.cargo.is_some()
    }
    fn simple_done(&self, lanes: Lanes, i: usize) -> bool {
        lanes.simple & (1 << i) == 0 || self.simple.contains_key(&i)
    }
}

/// Assemble a `ScanResult` from the providers, given which binaries are
/// available. Availability is passed in (not probed) so the whole pipeline is
/// hermetically testable with a mock runner.
///
/// The lanes — pacman, the AUR, flatpak, and `du` cache sizing — run on scoped
/// threads: wall time is the slowest lane, not the sum. They report
/// over a channel as they finish, and `progress` is called with a partial
/// result each time, carrying `last_scanned` only for the sources whose own
/// data is complete. Provider failures are isolated: a source that errors is
/// logged and skipped, never aborting the others (design §6).
fn assemble(
    runner: &dyn CommandRunner,
    config: &Config,
    found: Availability,
    aur_helper: aur::HelperChoice,
    home_dir: Option<&Path>,
    progress: Option<&dyn Fn(Progress)>,
) -> ScanResult {
    let Availability {
        pacman: pacman_available,
        flatpak: flatpak_available,
        checkupdates: checkupdates_available,
        cargo: cargo_available,
        simple: simple_available,
    } = found;
    let now = Utc::now();
    let flatpak_profile_dir = home_dir.map(|h| h.join(".var").join("app"));
    let flatpak_profile_dir = flatpak_profile_dir.as_deref();
    let lanes = Lanes {
        pacman: config.sources.pacman && pacman_available,
        flatpak: config.sources.flatpak && flatpak_available,
        aur: config.sources.aur && config.sources.pacman && pacman_available,
        cargo: config.sources.cargo && cargo_available,
        simple: simple_available & simple_mask(|s| (s.enabled)(config)),
    };

    if config.sources.pacman && !pacman_available {
        tracing::info!("pacman not found on PATH; skipping");
    }
    if config.sources.flatpak && !flatpak_available {
        tracing::info!("flatpak not found on PATH; skipping");
    }

    let mut parts = Parts::default();
    let mut checking: std::collections::HashMap<SourceId, std::time::Instant> = Default::default();
    let mut check_ms = std::collections::BTreeMap::new();
    // The sources exist from the moment their binaries are found: the first
    // frame the user sees is a dashboard with rows, not a splash.
    let input = ComposeInput {
        now,
        config,
        lanes,
        pacman_available,
        flatpak_available,
        checkupdates_available,
        cargo_available,
        simple_available,
        aur_helper: &aur_helper,
    };
    let partial = |parts: &Parts| {
        if let Some(report) = progress {
            report(Progress::Partial(Box::new(compose(parts, &input))));
        }
    };
    partial(&parts);

    let (news, mirror) = std::thread::scope(|s| {
        // Neither advisory needs the inventory. Keep it off the source
        // channel so it cannot delay a row or trigger another snapshot.
        let advisories = s.spawn(|| network(runner, config, lanes.pacman));
        let (tx, rx) = std::sync::mpsc::channel::<LaneResult>();

        let pacman_tx = tx.clone();
        s.spawn(move || {
            if !lanes.pacman {
                return;
            }
            let provider = PacmanProvider::with_checkupdates(runner, checkupdates_available);
            let phase = |phase| {
                let _ = pacman_tx.send(LaneResult::Phase(SourceId::pacman(), phase));
            };
            let (pkgs, ups, error) = collect_provider(
                provider.scan_installed(&|n| phase(Phase::Reading(n))),
                || {
                    phase(Phase::Checking);
                    provider.scan_updates()
                },
                SourceId::pacman(),
            );
            if let Some(error) = error {
                let _ = pacman_tx.send(error);
            }
            let _ = pacman_tx.send(LaneResult::Pacman(pkgs, ups));
        });

        let flatpak_tx = tx.clone();
        s.spawn(move || {
            if !lanes.flatpak {
                return;
            }
            let phase = |phase| {
                let _ = flatpak_tx.send(LaneResult::Phase(SourceId::flatpak(), phase));
            };
            let (pkgs, ups, error) = {
                let provider = FlatpakProvider::new(runner);
                collect_provider(
                    provider.scan_installed(),
                    || {
                        phase(Phase::Checking);
                        provider.scan_updates()
                    },
                    SourceId::flatpak(),
                )
            };
            if let Some(error) = error {
                let _ = flatpak_tx.send(error);
            }
            let sizes = gather_profile_sizes(runner, flatpak_profile_dir, &pkgs, &|done, all| {
                phase(Phase::Measuring(done, all))
            });
            let _ = flatpak_tx.send(LaneResult::Flatpak((pkgs, ups, sizes)));
        });

        let offers_tx = tx.clone();
        s.spawn(move || {
            if !lanes.pacman {
                return;
            }
            // The sync databases are already on disk: no network, no
            // privilege, 0.16s for 15,000 lines. What the repos offer is what
            // decides whether an installed package can still move (#78).
            let (offers, complete) = match pacman::sync_inventory(runner) {
                Ok(offers) => offers,
                Err(err) => {
                    tracing::error!(error = %err, "pacman -Sl failed; no repo versions");
                    let _ = offers_tx.send(LaneResult::Error(SourceId::pacman(), err.to_string()));
                    (Vec::new(), false)
                }
            };
            let _ = offers_tx.send(LaneResult::RepoOffers(offers, complete));
        });

        let cargo_tx = tx.clone();
        s.spawn(move || {
            if !lanes.cargo {
                return;
            }
            // Cargo's record is a file, not a command: read it here and hand
            // the text to the pure parser (the `staleness_with` pattern).
            let packages = match read_cargo_record(home_dir) {
                Some(text) => match crate::providers::cargo::parse_installed(&text) {
                    Ok(pkgs) => pkgs,
                    Err(err) => {
                        tracing::error!(error = %err, "could not parse cargo's record");
                        let _ = cargo_tx.send(LaneResult::InventoryError(
                            SourceId::cargo(),
                            err.to_string(),
                        ));
                        Vec::new()
                    }
                },
                // No record means nothing has been `cargo install`ed, which is
                // an empty source rather than a failure (design §6).
                None => Vec::new(),
            };
            let _ = cargo_tx.send(LaneResult::Phase(SourceId::cargo(), Phase::Checking));
            let updates = match crate::providers::cargo::scan_updates(runner) {
                Ok(ups) => ups,
                Err(err) => {
                    tracing::error!(error = %err, "cargo update check failed; no cargo updates");
                    let _ = cargo_tx.send(LaneResult::Error(SourceId::cargo(), err.to_string()));
                    Vec::new()
                }
            };
            let _ = cargo_tx.send(LaneResult::Cargo(packages, updates));
        });

        for (i, source) in SIMPLE.iter().enumerate() {
            if lanes.simple & (1 << i) == 0 {
                continue;
            }
            let simple_tx = tx.clone();
            s.spawn(move || {
                let (pkgs, ups) = match (source.scan)(runner) {
                    Ok(found) => found,
                    Err(crate::providers::ProviderError::Incomplete { packages, reason }) => {
                        tracing::error!(source=source.id,error=%reason,"incomplete scan");
                        let _ = simple_tx.send(LaneResult::Error(source.source_id(), reason));
                        (packages, vec![])
                    }
                    Err(err) => {
                        tracing::error!(source = source.id, error = %err, "scan failed");
                        let _ = simple_tx.send(LaneResult::InventoryError(
                            source.source_id(),
                            err.to_string(),
                        ));
                        Default::default()
                    }
                };
                let _ = simple_tx.send(LaneResult::Simple(i, pkgs, ups));
            });
        }

        let du_tx = tx.clone();
        let helper = aur_helper.helper();
        s.spawn(move || {
            let sizes = gather_cache_sizes(runner, lanes.pacman, helper, home_dir, &config.cleanup);
            let _ = du_tx.send(LaneResult::Sizes(sizes));
        });

        let aur_tx = tx.clone();
        s.spawn(move || {
            if !lanes.aur {
                return;
            }
            // Two messages, because they take very different times: `-Qm` is
            // local and immediate, the helper's `-Qua` is a network round
            // trip. Sending them separately is what lets the pacman row land
            // without waiting for the AUR's update check.
            let foreign = match aur::foreign_names(runner) {
                Ok(names) => names,
                Err(err) => {
                    tracing::error!(error = %err, "pacman -Qm failed; no aur source");
                    let _ = aur_tx.send(LaneResult::InventoryError(
                        SourceId::pacman(),
                        err.to_string(),
                    ));
                    let _ =
                        aur_tx.send(LaneResult::InventoryError(SourceId::aur(), err.to_string()));
                    Default::default()
                }
            };
            let _ = aur_tx.send(LaneResult::AurForeign(foreign));

            let updates = if let Some(helper) = helper {
                let _ = aur_tx.send(LaneResult::Phase(SourceId::aur(), Phase::Checking));
                match aur::scan_updates(runner, helper, config.scan.aur_devel) {
                    Ok(ups) => ups,
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            helper = %helper.bin(),
                            "AUR update check failed; no aur updates"
                        );
                        let _ = aur_tx.send(LaneResult::Error(SourceId::aur(), err.to_string()));
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            let _ = aur_tx.send(LaneResult::AurUpdates(updates));
        });

        // The loop's own sender, or the receive below would never end.
        drop(tx);

        for message in rx {
            // The next word from a lane ends its check, and a failed check
            // says nothing about how long a good one takes.
            let (id, ok) = match &message {
                LaneResult::Phase(id, Phase::Measuring(..)) => (Some(id.clone()), true),
                LaneResult::Pacman(..) => (Some(SourceId::pacman()), true),
                LaneResult::Flatpak(_) => (Some(SourceId::flatpak()), true),
                LaneResult::Cargo(..) => (Some(SourceId::cargo()), true),
                LaneResult::AurUpdates(_) => (Some(SourceId::aur()), true),
                LaneResult::Error(id, _) => (Some(id.clone()), false),
                _ => (None, false),
            };
            if let Some(id) = id
                && let Some(started) = checking.remove(&id)
                && ok
            {
                let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                check_ms.insert(id.to_string(), ms);
            }
            match message {
                LaneResult::Phase(id, phase) => {
                    if phase == Phase::Checking {
                        checking.insert(id.clone(), std::time::Instant::now());
                    }
                    if let Some(report) = progress {
                        report(Progress::Phase(id, phase));
                    }
                    continue;
                }
                LaneResult::InventoryError(id, error) => {
                    parts.inventory_errors.insert(id.clone());
                    parts.errors.insert(id, error);
                }
                LaneResult::Error(id, error) => {
                    parts.errors.insert(id, error);
                }
                LaneResult::Pacman(pkgs, ups) => parts.pacman = Some((pkgs, ups)),
                LaneResult::Flatpak(lane) => parts.flatpak = Some(lane),
                LaneResult::Cargo(pkgs, ups) => parts.cargo = Some((pkgs, ups)),
                LaneResult::Simple(i, pkgs, ups) => {
                    parts.simple.insert(i, (pkgs, ups));
                }
                LaneResult::RepoOffers(offers, complete) => {
                    parts.offers = Some(offers);
                    parts.offers_complete = complete;
                }
                LaneResult::Sizes(sizes) => parts.sizes = Some(sizes),
                LaneResult::AurForeign(names) => parts.foreign = Some(names),
                LaneResult::AurUpdates(ups) => parts.aur_updates = Some(ups),
            }
            partial(&parts);
        }
        advisories.join().unwrap_or_default()
    });

    let mut scan = compose(&parts, &input);
    scan.kernel = read_running_kernel();
    (scan.pacfiles, scan.pacfiles_checked) = find_pacfiles(&config.cleanup.config_dirs);
    scan.news = news;
    scan.mirror = mirror;
    // What each repo serves, against what pacman accepts (#78): one local
    // `pacman -Si`, after the lanes, because it needs the repo list.
    if lanes.pacman
        && let Some(offers) = &parts.offers
    {
        scan.repo_arch = pacman::repo_arch(runner, offers);
        if parts.offers_complete {
            // repo_version only records *different* versions. Even an equal
            // version must block a hold because paru forwards it to pacman.
            let names: std::collections::HashSet<_> =
                offers.iter().map(|o| o.name.as_str()).collect();
            for p in &scan.packages {
                if p.source_id == SourceId::aur() && p.foreign && !names.contains(p.name.as_str()) {
                    scan.aur_only.insert(p.name.clone());
                }
            }
        }
    }
    scan.shadows = find_shadows(
        runner,
        home_dir,
        &scan.packages,
        lanes.pacman,
        &mut scan.overlap_failures,
    );
    if config.scan.stale_services {
        (scan.stale_processes, scan.services_checked) = find_stale_processes();
    }

    if lanes.aur
        && let Some((helper, home)) = aur_helper.helper().zip(home_dir)
    {
        scan.build_deps = read_build_deps(helper, home, &scan.packages);
    }
    scan.check_ms = check_ms;

    // Migration-advisory probe. Which paths matter is pure analyzer
    // logic (overlap candidates → their profile-dir pairs); the scanner only
    // expands `~` and measures. Runs after the lanes join because it needs
    // the assembled package list.
    let candidates = crate::analyzer::detect_overlaps(
        &scan,
        &config.overlap.ignore,
        &config.overlap.extra_mappings,
    );
    let paths = crate::analyzer::migrate::probe_paths(&candidates, &config.overlap.extra_mappings);
    scan.profile_dir_sizes = measure_profile_dirs(runner, home_dir, &paths);
    scan
}

/// The news feed and the mirror check (#1, #6), side by side. A dead
/// network costs one timeout: the news and the master's marker fail
/// together, and the mirror is asked only when the master answered. A
/// mirror that hangs after that adds one more. Each is off with its knob.
fn network(
    runner: &dyn CommandRunner,
    config: &Config,
    pacman: bool,
) -> (
    Vec<crate::providers::news::NewsItem>,
    Option<crate::providers::mirror::MirrorCheck>,
) {
    let timeout = config.scan.provider_timeout_secs;
    std::thread::scope(|s| {
        let news = s.spawn(|| {
            if config.scan.arch_news && pacman {
                crate::providers::news::fetch(runner, timeout)
            } else {
                Vec::new()
            }
        });
        let mirror = (config.scan.mirror_check && pacman)
            .then(|| crate::providers::mirror::check(runner, timeout))
            .flatten();
        (news.join().unwrap_or_default(), mirror)
    })
}

/// The unchanging half of what `compose` needs.
struct ComposeInput<'a> {
    now: DateTime<Utc>,
    config: &'a Config,
    lanes: Lanes,
    pacman_available: bool,
    flatpak_available: bool,
    checkupdates_available: bool,
    cargo_available: bool,
    simple_available: u32,
    aur_helper: &'a aur::HelperChoice,
}

/// Build a `ScanResult` from whatever the lanes have reported.
///
/// `last_scanned` is set only for a source this run actually scanned: a
/// source whose binary is missing never reports, and stamping it with "just
/// now" would say it had been looked at.
///
/// Called for every partial as well as for the finished scan, so the two can
/// never disagree about how a package list is assembled. A source carries
/// `last_scanned` only once its own data has settled — that is what the
/// dashboard reads to decide whether a count is real (design §13).
fn compose(parts: &Parts, input: &ComposeInput) -> ScanResult {
    let ComposeInput {
        now,
        config,
        lanes,
        pacman_available,
        flatpak_available,
        checkupdates_available,
        cargo_available,
        simple_available,
        aur_helper,
    } = *input;

    let mut sources = Vec::new();
    if config.sources.pacman {
        sources.push(Source {
            id: SourceId::pacman(),
            kind: SourceKind::Pacman,
            available: pacman_available,
            last_scanned: (lanes.pacman && parts.pacman_done(lanes)).then_some(now),
            accurate_updates: checkupdates_available,
            scan_error: parts.errors.get(&SourceId::pacman()).cloned(),
        });
    }
    if config.sources.aur {
        // Foreign packages list via pacman either way; "available" means the
        // update path (a helper) exists — its absence shows as "not found".
        sources.push(Source {
            id: SourceId::aur(),
            kind: SourceKind::Aur,
            available: aur_helper.helper().is_some() && pacman_available,
            last_scanned: (lanes.aur && parts.aur_done(lanes)).then_some(now),
            accurate_updates: true,
            scan_error: parts.errors.get(&SourceId::aur()).cloned(),
        });
    }
    if config.sources.flatpak {
        // One tool keeps both installations up to date, so flatpak is one
        // source; the scope rides on each package (design §13, 2026-09-07).
        // The include knobs filter packages rather than hiding a source row.
        sources.push(Source {
            id: SourceId::flatpak(),
            kind: SourceKind::Flatpak,
            available: flatpak_available,
            last_scanned: (lanes.flatpak && parts.flatpak_done(lanes)).then_some(now),
            accurate_updates: true,
            scan_error: parts.errors.get(&SourceId::flatpak()).cloned(),
        });
    }

    if config.sources.cargo {
        // `cargo` itself makes the source meaningful; `cargo-update` is what
        // makes its updates knowable, and its absence reads the same way a
        // missing AUR helper does — the crates still list.
        // "Available" means the *update path* exists, the same as it does for
        // the aur source: the crates still list without `cargo-update`, but
        // nothing can tell you whether they are current, and a row reading
        // "0 updates" would be claiming something nobody checked.
        let can_update =
            crate::providers::binary_on_path(crate::providers::cargo::INSTALL_UPDATE_BIN);
        sources.push(Source {
            id: SourceId::cargo(),
            kind: SourceKind::Cargo,
            available: cargo_available && can_update,
            last_scanned: (lanes.cargo && parts.cargo_done(lanes)).then_some(now),
            accurate_updates: can_update,
            scan_error: parts.errors.get(&SourceId::cargo()).cloned(),
        });
    }
    for (i, simple) in SIMPLE.iter().enumerate() {
        if !(simple.enabled)(config) {
            continue;
        }
        let id = simple.source_id();
        sources.push(Source {
            kind: simple.kind.clone(),
            available: simple_available & (1 << i) != 0,
            last_scanned: (lanes.simple & (1 << i) != 0 && parts.simple_done(lanes, i))
                .then_some(now),
            // A cached index makes the count a floor (#17).
            accurate_updates: simple.refresh.is_none(),
            scan_error: parts.errors.get(&id).cloned(),
            id,
        });
    }

    let mut packages = Vec::new();
    let mut updates = Vec::new();

    // pacman's list is only assembled once `-Qm` is in, or the same package
    // would be counted under pacman and then move to the aur.
    if parts.pacman_done(lanes) {
        if let Some((pkgs, ups)) = &parts.pacman {
            packages.extend(pkgs.iter().cloned());
            updates.extend(ups.iter().cloned());
        }
        // Foreign packages keep their full pacman -Qi metadata but belong to
        // the aur source — everything downstream keys on source_id.
        //
        // Foreign is not the same as from the AUR, though (#77). A repo that
        // is removed from pacman.conf leaves its packages foreign without
        // their ever having touched the AUR, so only the ones built on this
        // machine are relabelled; the rest stay pacman's, which is what still
        // manages them.
        // What the repos offer, for the packages where that differs from what
        // is installed. Stored as a fact; whether a difference is an update or
        // a package the repos can no longer reach is the analyzer's call
        // (#78).
        if let Some(offers) = &parts.offers {
            // The *first* repo that carries a package wins, not the one with
            // the highest version: pacman walks the sync databases in the
            // order `pacman.conf` lists them and takes the first match, which
            // `pacman -Sl` prints in that same order.
            //
            // Taking the maximum instead invents updates. On the author's
            // machine `[cachyos-v3]` precedes `[core]` and offers
            // `binutils 2.47-2` — exactly what is installed — while core has
            // 2.47-4; pacman reports nothing to do, and a maximum would have
            // claimed seven pending updates that will never happen.
            let mut best: std::collections::HashMap<&str, (&str, &str)> =
                std::collections::HashMap::new();
            for offer in offers {
                best.entry(offer.name.as_str())
                    .or_insert((offer.repo.as_str(), offer.version.as_str()));
            }
            for pkg in packages.iter_mut() {
                if let Some((repo, version)) = best.get(pkg.name.as_str())
                    && *version != pkg.version
                {
                    pkg.repo_version = Some(((*repo).to_string(), (*version).to_string()));
                }
            }
        }
        if let Some(foreign) = &parts.foreign {
            for pkg in packages.iter_mut().filter(|p| foreign.contains(&p.name)) {
                pkg.foreign = true;
                if lanes.aur && crate::analyzer::provenance::built_here(pkg) {
                    pkg.source_id = SourceId::aur();
                }
            }
        }
    }
    if let Some(ups) = &parts.aur_updates {
        updates.extend(ups.iter().cloned());
    }

    if let Some((pkgs, ups)) = &parts.cargo {
        packages.extend(pkgs.iter().cloned());
        updates.extend(ups.iter().cloned());
    }
    for i in 0..SIMPLE.len() {
        if let Some((pkgs, ups)) = parts.simple.get(&i) {
            packages.extend(pkgs.iter().cloned());
            updates.extend(ups.iter().cloned());
        }
    }

    let mut flatpak_profile_sizes = Default::default();
    if let Some((pkgs, ups, sizes)) = &parts.flatpak {
        // The include knobs used to decide which flatpak *sources* existed.
        // With one flatpak source they filter packages instead — same knob,
        // same meaning ("show me user installs"), one row on the dashboard.
        let keep_scope = |scope: Option<FlatpakScope>| match scope {
            Some(FlatpakScope::User) => config.scan.flatpak_include_user,
            Some(FlatpakScope::System) => config.scan.flatpak_include_system,
            // A flatpak whose installation column was unreadable is kept:
            // hiding an installed package is a worse answer than showing one
            // whose scope is unknown.
            None => true,
        };
        let kept: Vec<Package> = pkgs
            .iter()
            .filter(|p| keep_scope(p.scope))
            .cloned()
            .collect();
        let mut flatpak_updates = ups.clone();
        packages.extend(kept);
        reconcile_flatpak_updates(&mut flatpak_updates, &packages);
        // An update for a package that was filtered out has nothing to update.
        flatpak_updates.retain(|u| {
            packages
                .iter()
                .any(|p| p.name == u.package_name && p.source_id == u.source_id)
        });
        updates.append(&mut flatpak_updates);
        flatpak_profile_sizes = sizes.clone();
    }

    ScanResult {
        schema_version: SCHEMA_VERSION,
        scanned_at: now,
        sources,
        packages,
        updates,
        cached_archives: None,
        pacman_estimate: None,
        npm_prefix: None,
        aur_only: Default::default(),
        services_checked: false,
        pacfiles_checked: false,
        cache_sizes: parts.sizes.clone().unwrap_or_default(),
        flatpak_profile_sizes,
        profile_dir_sizes: Default::default(),
        aur_helper: aur_helper.clone(),
        kernel: None,
        pacfiles: Vec::new(),
        stale_processes: Vec::new(),
        repo_arch: Default::default(),
        news: Vec::new(),
        mirror: None,
        overlap_failures: parts.inventory_errors.clone(),
        build_deps: Default::default(),
        check_ms: Default::default(),
        shadows: Vec::new(),
    }
}

/// Measure the migration advisory's candidate dirs (`~/`-relative paths from
/// the pure probe). Dirs that don't exist (du fails) are simply absent.
/// ponytail: du -sb per dir — a probed Steam library takes seconds; fine
/// because it only runs for apps installed on *both* sides.
fn measure_profile_dirs(
    runner: &dyn CommandRunner,
    home: Option<&Path>,
    paths: &[String],
) -> std::collections::HashMap<String, u64> {
    let Some(home) = home else {
        return Default::default();
    };
    let mut sizes = std::collections::HashMap::new();
    for path in paths {
        let Some(rel) = path.strip_prefix("~/") else {
            continue;
        };
        let abs = home.join(rel);
        let Some(abs) = abs.to_str() else { continue };
        if let Ok(out) = runner.run("du", &["-sb", abs])
            && out.exit_code == 0
            && let Some(bytes) = parse_du_bytes(&out.stdout)
        {
            sizes.insert(path.clone(), bytes);
        }
    }
    sizes
}

/// Gather disk-usage figures: pacman cache total, what paccache would
/// actually reclaim (design §3), and the AUR build cache of
/// whichever helper is in use.
fn gather_cache_sizes(
    runner: &dyn CommandRunner,
    pacman_available: bool,
    aur_helper: Option<aur::AurHelper>,
    home: Option<&Path>,
    cleanup: &crate::config::schema::Cleanup,
) -> CacheSizes {
    let pacman_cache_bytes = pacman_available
        .then(|| runner.run("du", &["-sb", PACMAN_CACHE_DIR]))
        .and_then(Result::ok)
        .filter(|out| out.exit_code == 0)
        .and_then(|out| parse_du_bytes(&out.stdout));
    // The dry runs mirror the suggested command. paccache missing → command
    // fails → None (the pane shows the total alone).
    let saved = |args: &str| {
        let out = runner.run("paccache", &[args]).ok()?;
        (out.exit_code == 0)
            .then(|| parse_paccache_saved(&format!("{}\n{}", out.stdout, out.stderr)))?
    };
    let old = cleanup.keep_old_packages;
    let gone = cleanup.keep_uninstalled_packages;
    let mut paccache = format!("paccache -rk{old}");
    let mut pacman_cache_reclaimable_bytes = pacman_available
        .then(|| saved(&format!("-dk{old}")))
        .flatten();
    if gone < old {
        paccache.push_str(&format!(" && paccache -ruk{gone}"));
        // The first prune already takes uninstalled packages down to `old`:
        // count only what the second one adds.
        pacman_cache_reclaimable_bytes = pacman_cache_reclaimable_bytes.and_then(|all| {
            let more = saved(&format!("-duk{gone}"))?;
            Some(all + more.saturating_sub(saved(&format!("-duk{old}"))?))
        });
    }
    // All three helpers keep their build cache at `~/.cache/<binary name>`,
    // so the binary name is the directory name. No helper means nothing to
    // measure — an absent number rather than paru's, which would be a figure
    // for a tool the user does not have (design §3).
    let aur_cache_bytes = aur_helper
        .zip(home)
        .map(|(helper, h)| h.join(".cache").join(helper.bin()))
        .and_then(|dir| dir.to_str().map(String::from))
        .and_then(|dir| runner.run("du", &["-sb", &dir]).ok())
        .filter(|out| out.exit_code == 0)
        .and_then(|out| parse_du_bytes(&out.stdout));
    CacheSizes {
        pacman_cache_bytes,
        pacman_cache_reclaimable_bytes,
        paccache,
        aur_cache_bytes,
    }
}

/// What each installed AUR package needed only to be built, from the
/// `.SRCINFO` the helper kept when it built it (#34). Empty for pikaur, whose
/// layout has not been checked, and for a package whose clone was cleaned: a
/// missing file means no label, never a wrong one.
fn read_build_deps(
    helper: aur::AurHelper,
    home: &Path,
    packages: &[Package],
) -> std::collections::BTreeMap<String, Vec<String>> {
    let cache = home.join(".cache");
    let dir = match helper {
        aur::AurHelper::Paru => cache.join("paru/clone"),
        aur::AurHelper::Yay => cache.join("yay"),
        aur::AurHelper::Pikaur => return Default::default(),
    };
    let aur = SourceId::aur();
    let installed: std::collections::HashSet<&str> = packages
        .iter()
        .filter(|p| p.source_id == aur)
        .map(|p| p.name.as_str())
        .collect();
    let clones = std::fs::read_dir(dir).into_iter().flatten().flatten();
    clones
        .filter_map(|clone| std::fs::read_to_string(clone.path().join(".SRCINFO")).ok())
        .filter_map(|text| aur::parse_build_deps(&text, |name| installed.contains(name)))
        .collect()
}

/// `du -sb <dir>` prints `<bytes>\t<path>`; take the leading byte count.
fn parse_du_bytes(stdout: &str) -> Option<u64> {
    stdout.split_whitespace().next()?.parse().ok()
}

/// paccache's dry run ends in either `==> no candidate packages found for
/// pruning` (nothing to reclaim) or `==> finished dry run: N candidates
/// (disk space saved: 806.97 MiB)`. Anything else is unparseable → `None`.
fn parse_paccache_saved(output: &str) -> Option<u64> {
    if output.contains("no candidate packages found") {
        return Some(0);
    }
    let rest = output.split("disk space saved: ").nth(1)?;
    let mut parts = rest.split_whitespace();
    let number: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next()?.trim_end_matches(')');
    let factor: u64 = match unit {
        "B" => 1,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        "TiB" => 1 << 40,
        _ => return None,
    };
    Some((number * factor as f64) as u64)
}

/// Size of `~/.var/app/<id>` per scanned Flatpak app (design §9 heuristic 2:
/// user data weighs into the overlap tradeoff). Apps without a profile dir
/// (du fails or prints nothing) are simply absent. Runtimes have no profile.
fn gather_profile_sizes(
    runner: &dyn CommandRunner,
    base: Option<&Path>,
    packages: &[Package],
    measured: &dyn Fn(usize, usize),
) -> std::collections::HashMap<String, u64> {
    let Some(base) = base else {
        return Default::default();
    };
    let mut sizes = std::collections::HashMap::new();
    let apps: Vec<_> = packages.iter().filter(|p| !p.runtime).collect();
    for (done, app) in apps.iter().enumerate() {
        measured(done, apps.len());
        let dir = base.join(&app.name);
        let Some(dir) = dir.to_str() else { continue };
        if let Ok(out) = runner.run("du", &["-sb", dir])
            && out.exit_code == 0
            && let Some(bytes) = parse_du_bytes(&out.stdout)
        {
            sizes.insert(app.name.clone(), bytes);
        }
    }
    sizes
}

/// Run one provider's scans, logging any failure and returning what survived.
fn collect_provider<E: std::fmt::Display>(
    installed: Result<Vec<Package>, E>,
    updates: impl FnOnce() -> Result<Vec<PendingUpdate>, E>,
    id: SourceId,
) -> (Vec<Package>, Vec<PendingUpdate>, Option<LaneResult>) {
    let mut error = None;
    let packages = match installed {
        Ok(pkgs) => pkgs,
        Err(err) => {
            tracing::error!(source = %id, error = %err, "scan_installed failed");
            error = Some(LaneResult::InventoryError(id.clone(), err.to_string()));
            Vec::new()
        }
    };
    let updates = match updates() {
        Ok(ups) => ups,
        Err(err) => {
            tracing::error!(source = %id, error = %err, "scan_updates failed");
            error.get_or_insert_with(|| LaneResult::Error(id, err.to_string()));
            Vec::new()
        }
    };
    (packages, updates, error)
}

/// Fill in the current version for flatpak updates by matching app ids
/// against the installed list — `remote-ls` reports only what is available.
///
/// It used to fix up the source id too, when a scoped id had to be guessed
/// back from the installed package. There is one flatpak id now, so the
/// provider already sets it; the scope lives on the installed package and the
/// planner reads it there.
fn reconcile_flatpak_updates(updates: &mut [PendingUpdate], installed: &[Package]) {
    for update in updates.iter_mut() {
        // The provider can only put the new size here.
        let new = update.size.net.take();
        let mut matches = installed
            .iter()
            .filter(|p| p.name == update.package_name && p.source_id == update.source_id);
        if let Some(first) = matches.next() {
            let one = matches.clone().next().is_none();
            // From 1 GB flatpak rounds to 100 MB, too coarse for a difference.
            update.size.net = new
                .zip(first.size_bytes.and_then(|b| i64::try_from(b).ok()))
                .filter(|&(new, old)| one && new.max(old) < 1_000_000_000)
                .map(|(new, old)| new - old);
            update.current_version = if matches.all(|p| p.version == first.version) {
                first.version.clone()
            } else {
                String::new()
            };
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn absent_config_roots_are_unknown() {
        assert!(!super::find_pacfiles(&[]).1);
        assert!(!super::find_pacfiles(&["/proc/self/missing-paclens-config".into()]).1);
    }

    #[test]
    fn only_what_was_logged_after_the_mark_counts() {
        let dir = std::env::temp_dir().join(format!("paclens-mark-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("pacman.log");
        std::fs::write(&log, "old\n").unwrap();
        let mark = log_mark(&log);
        assert_eq!(log_after(&log, &mark).as_deref(), Some(""));
        std::fs::write(&log, "old\nnew\n").unwrap();
        assert_eq!(log_after(&log, &mark).as_deref(), Some("new\n"));
        std::fs::write(&log, "").unwrap();
        assert_eq!(log_after(&log, &mark), None, "cut");
        std::fs::rename(&log, dir.join("pacman.log.1")).unwrap();
        std::fs::write(&log, "another, and longer\n").unwrap();
        assert_eq!(log_after(&log, &mark), None, "replaced");
        assert_eq!(log_after(&log, ""), None, "no mark");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archive_names_follow_only_regular_file_links() -> std::io::Result<()> {
        use std::{fs, os::unix::fs::symlink};
        let dir = std::env::temp_dir().join(format!("paclens-links-{}", std::process::id()));
        fs::create_dir(&dir)?;
        fs::write(dir.join("target"), [])?;
        symlink("target", dir.join("a.pkg.tar.zst"))?;
        symlink("target", dir.join("a.pkg.tar.zst.sig"))?;
        symlink(".", dir.join("dir.pkg.tar.zst"))?;
        symlink("missing", dir.join("broken.pkg.tar.zst"))?;
        assert_eq!(
            super::archive_names(&dir)?,
            ["a.pkg.tar.zst", "a.pkg.tar.zst.sig"]
        );
        fs::remove_dir_all(dir)
    }

    #[test]
    fn news_can_start_before_the_update_check_finishes() {
        use std::sync::{Mutex, mpsc};
        struct Runner {
            news: mpsc::Sender<()>,
            started: Mutex<mpsc::Receiver<()>>,
        }
        impl CommandRunner for Runner {
            fn run(
                &self,
                bin: &str,
                args: &[&str],
            ) -> std::io::Result<crate::providers::CommandOutput> {
                if bin == "curl" && args.contains(&crate::providers::news::FEED) {
                    self.news.send(()).unwrap();
                }
                if bin == "checkupdates" {
                    self.started
                        .lock()
                        .unwrap()
                        .recv_timeout(std::time::Duration::from_secs(3))
                        .expect("news should not wait for checkupdates");
                }
                full_runner().run(bin, args)
            }
        }
        let (news, started) = mpsc::channel();
        let mut config = Config::default();
        config.scan.mirror_check = false;
        config.scan.arch_news = true;
        config.scan.stale_services = false;
        let scan = assemble(
            &Runner {
                news,
                started: Mutex::new(started),
            },
            &config,
            Availability {
                pacman: true,
                flatpak: false,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        assert!(!scan.updates.is_empty());
    }

    #[test]
    fn the_mirror_check_runs_only_with_its_knob_and_pacman() {
        use crate::providers::test_support::MockRunner;
        let runner = MockRunner::new().with(
            "pacman-conf --repo=core Server",
            "https://m.org/core/os/x86_64\n",
            0,
        );
        let mut config = Config::default();
        config.scan.arch_news = false;
        let (_, m) = super::network(&runner, &config, true);
        assert_eq!(m.unwrap().server, "https://m.org/core/os/x86_64");
        assert_eq!(super::network(&runner, &config, false).1, None);
        config.scan.mirror_check = false;
        assert_eq!(super::network(&runner, &config, true).1, None);
    }

    mod db_lock {
        use super::super::{probe_db_lock_at, recheck_db_lock_at};
        use crate::analyzer::dblock::DbLock;
        use crate::model::Confidence;
        use std::path::{Path, PathBuf};

        /// A lock file and a fake `/proc` with the given (pid, comm) entries.
        fn tree(tag: &str, procs: &[(u32, &str)]) -> (PathBuf, PathBuf) {
            let root =
                std::env::temp_dir().join(format!("paclens-dblock-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let proc_root = root.join("proc");
            for (pid, comm) in procs {
                let dir = proc_root.join(pid.to_string());
                std::fs::create_dir_all(dir.join("fd")).unwrap();
                std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
            }
            std::fs::create_dir_all(proc_root.join("self/ns")).unwrap();
            std::os::unix::fs::symlink("pid:[4026531836]", proc_root.join("self/ns/pid")).unwrap();
            let lock = root.join("db.lck");
            std::fs::write(&lock, "").unwrap();
            (lock, proc_root)
        }

        fn hold(proc_root: &Path, pid: u32, target: &Path) {
            let fd = proc_root.join(pid.to_string()).join("fd/3");
            std::os::unix::fs::symlink(target, fd).unwrap();
        }

        #[test]
        fn no_lock_file_is_free() {
            let (lock, proc_root) = tree("free", &[(1, "systemd"), (7, "pacman")]);
            std::fs::remove_file(&lock).unwrap();
            assert_eq!(probe_db_lock_at(&lock, &proc_root), DbLock::Free);
        }

        #[test]
        fn an_fd_on_the_lock_names_the_holder() {
            let (lock, proc_root) = tree("fd", &[(1, "systemd"), (42, "alpm-gui")]);
            hold(&proc_root, 42, &lock);
            assert_eq!(
                probe_db_lock_at(&lock, &proc_root),
                DbLock::Held {
                    pid: 42,
                    name: "alpm-gui".into(),
                    confidence: Confidence::Confirmed
                }
            );
        }

        #[test]
        fn an_fd_on_some_other_file_is_not_the_lock() {
            let (lock, proc_root) = tree("other-fd", &[(1, "systemd"), (42, "vim")]);
            hold(&proc_root, 42, &proc_root.join("1/comm"));
            assert_eq!(probe_db_lock_at(&lock, &proc_root), DbLock::Stale);
        }

        #[test]
        fn a_running_pacman_is_found_by_name() {
            let (lock, proc_root) = tree("name", &[(1, "systemd"), (4242, "pacman")]);
            assert!(matches!(
                probe_db_lock_at(&lock, &proc_root),
                DbLock::Held {
                    pid: 4242,
                    confidence: Confidence::Inferred,
                    ..
                }
            ));
        }

        #[test]
        fn control_characters_in_a_name_are_dropped() {
            let (lock, proc_root) = tree("ctl", &[(1, "systemd"), (9, "ev\u{1b}[2Jil")]);
            hold(&proc_root, 9, &lock);
            match probe_db_lock_at(&lock, &proc_root) {
                DbLock::Held { name, .. } => assert_eq!(name, "ev[2Jil"),
                other => panic!("{other:?}"),
            }
        }

        #[test]
        fn nothing_found_with_everything_visible_is_likely_stale() {
            let (lock, proc_root) = tree("stale", &[(1, "systemd"), (2, "zsh")]);
            assert_eq!(probe_db_lock_at(&lock, &proc_root), DbLock::Stale);
        }

        #[test]
        fn hidden_pid_1_makes_it_unknown() {
            let (lock, proc_root) = tree("hidepid", &[(2000, "zsh")]);
            assert_eq!(probe_db_lock_at(&lock, &proc_root), DbLock::Unknown);
        }

        #[test]
        fn an_unreadable_comm_is_not_seeing_not_absence() {
            let (lock, proc_root) = tree("unreadable", &[(1, "systemd")]);
            // A process dir whose comm cannot be read (a directory, here).
            std::fs::create_dir_all(proc_root.join("77/comm")).unwrap();
            assert_eq!(probe_db_lock_at(&lock, &proc_root), DbLock::Unknown);
        }

        #[test]
        fn a_lock_that_cannot_be_stated_is_unknown_not_free() {
            // A path under a regular file: ENOTDIR, not ENOENT — a look that
            // failed, which must not let an update start.
            let (lock, proc_root) = tree("nostat", &[(1, "systemd")]);
            assert_eq!(
                probe_db_lock_at(&lock.join("db.lck"), &proc_root),
                DbLock::Unknown
            );
        }

        #[test]
        fn a_dangling_lock_symlink_is_still_a_lock() {
            let (lock, proc_root) = tree("dangling", &[(1, "systemd")]);
            std::fs::remove_file(&lock).unwrap();
            std::os::unix::fs::symlink(lock.with_extension("gone"), &lock).unwrap();
            assert_eq!(probe_db_lock_at(&lock, &proc_root), DbLock::Stale);
            assert_eq!(recheck_db_lock_at(&DbLock::Stale, &lock, &proc_root), None);
        }

        #[test]
        fn the_tick_clears_a_lock_that_went() {
            let (lock, proc_root) = tree("tick-gone", &[(1, "systemd")]);
            std::fs::remove_file(&lock).unwrap();
            assert_eq!(
                recheck_db_lock_at(&DbLock::Stale, &lock, &proc_root),
                Some(DbLock::Free)
            );
        }

        #[test]
        fn the_tick_never_reads_a_failed_stat_as_released() {
            let (lock, proc_root) = tree("tick-nostat", &[(1, "systemd")]);
            let bad = lock.join("db.lck"); // ENOTDIR, not ENOENT
            assert_eq!(recheck_db_lock_at(&DbLock::Unknown, &bad, &proc_root), None);
        }

        #[test]
        fn the_tick_reprobes_when_the_holder_exits() {
            let (lock, proc_root) = tree("tick-exit", &[(1, "systemd")]);
            let crashed = DbLock::Held {
                pid: 4242,
                name: "pacman".into(),
                confidence: Confidence::Inferred,
            };
            assert_eq!(
                recheck_db_lock_at(&crashed, &lock, &proc_root),
                Some(DbLock::Stale)
            );
        }

        #[test]
        fn the_tick_leaves_a_live_holder_and_a_free_lock_alone() {
            let (lock, proc_root) = tree("tick-live", &[(1, "systemd"), (4242, "pacman")]);
            let live = DbLock::Held {
                pid: 4242,
                name: "pacman".into(),
                confidence: Confidence::Inferred,
            };
            assert_eq!(recheck_db_lock_at(&live, &lock, &proc_root), None);
            std::fs::remove_file(&lock).unwrap();
            assert_eq!(recheck_db_lock_at(&DbLock::Free, &lock, &proc_root), None);
        }

        #[test]
        fn the_tick_sees_a_lock_taken_after_the_last_look() {
            let (lock, proc_root) = tree("tick-new", &[(1, "systemd"), (4242, "pacman")]);
            assert!(matches!(
                recheck_db_lock_at(&DbLock::Free, &lock, &proc_root),
                Some(DbLock::Held { pid: 4242, .. })
            ));
        }

        #[test]
        fn a_container_never_reads_as_stale() {
            // Its own pid 1 is readable, but the host's processes are not seen.
            let (lock, proc_root) = tree("container", &[(1, "init")]);
            let ns = proc_root.join("self/ns/pid");
            std::fs::remove_file(&ns).unwrap();
            std::os::unix::fs::symlink("pid:[4026532201]", &ns).unwrap();
            assert_eq!(probe_db_lock_at(&lock, &proc_root), DbLock::Unknown);
        }

        #[test]
        fn an_unreadable_proc_is_unknown() {
            let (lock, proc_root) = tree("noproc", &[]);
            std::fs::remove_dir_all(&proc_root).unwrap();
            assert_eq!(probe_db_lock_at(&lock, &proc_root), DbLock::Unknown);
        }
    }

    use super::*;
    use crate::model::InstallReason;
    use crate::providers::aur::HelperChoice as HC;
    use crate::providers::test_support::MockRunner;

    const QI_SMALL: &str = include_str!("../../tests/fixtures/pacman/qi_small_system.txt");
    const QU_SAMPLE: &str = include_str!("../../tests/fixtures/pacman/qu_sample.txt");
    const FP_LIST: &str = include_str!("../../tests/fixtures/flatpak/list_apps.txt");
    const FP_UPDATES: &str = include_str!("../../tests/fixtures/flatpak/remote_ls_updates.txt");
    const FP_LIST_KEY: &str = "flatpak list --app --columns=application,name,version,origin,installation,runtime,size,ref";
    const FP_RUNTIME_KEY: &str = "flatpak list --runtime --columns=application,name,version,origin,installation,runtime,size,ref";
    const FP_UPDATES_KEY: &str =
        "flatpak remote-ls --updates --columns=application,version,download-size,installed-size";
    const DU_KEY: &str = "du -sb /var/cache/pacman/pkg/";

    /// A runner with every command this pipeline issues stubbed to succeed.
    /// checkupdates is stubbed with the same sample as -Qu (same format), so
    /// tests pass whichever path `assemble` is told to take.
    fn full_runner() -> MockRunner {
        MockRunner::new()
            .with("pacman -Qi", QI_SMALL, 0)
            .with("pacman -Qu", QU_SAMPLE, 0)
            .with("checkupdates --nocolor", QU_SAMPLE, 0)
            .with(DU_KEY, "12345\t/var/cache/pacman/pkg/\n", 0)
            .with(FP_LIST_KEY, FP_LIST, 0)
            .with(FP_RUNTIME_KEY, "", 0)
            .with(FP_UPDATES_KEY, FP_UPDATES, 0)
    }

    #[test]
    fn profile_sizes_measured_per_app_missing_dirs_absent() {
        let runner = full_runner()
            .with(
                "du -sb /home/t/.var/app/org.mozilla.firefox",
                "52428800\t/home/t/.var/app/org.mozilla.firefox\n",
                0,
            )
            .with(
                "du -sb /home/t/.var/app/org.gnome.Calculator",
                "1024\t/home/t/.var/app/org.gnome.Calculator\n",
                0,
            )
            .with(
                "du -sb /home/t/.var/app/md.obsidian.Obsidian",
                "555 /partial",
                1,
            );
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            Some(Path::new("/home/t")),
            None,
        );
        assert_eq!(
            scan.flatpak_profile_sizes.get("org.mozilla.firefox"),
            Some(&52_428_800)
        );
        assert_eq!(
            scan.flatpak_profile_sizes.get("org.gnome.Calculator"),
            Some(&1024)
        );
        assert!(
            !scan
                .flatpak_profile_sizes
                .contains_key("md.obsidian.Obsidian"),
            "missing dir must be absent"
        );
    }

    /// A minimal -Qi stanza for firefox, appended to QI_SMALL so the scan
    /// contains an overlap with the FP_LIST org.mozilla.firefox app.
    const FIREFOX_QI: &str = "Name            : firefox\n\
                              Version         : 141.0-1\n\
                              Description     : Fast, Private & Safe Web Browser\n\
                              Depends On      : None\n\
                              Required By     : None\n\
                              Optional Deps   : None\n\
                              Provides        : None\n\
                              Installed Size  : 250.00 MiB\n\
                              Install Reason  : Explicitly installed\n";

    #[test]
    fn migration_probe_measures_existing_profile_dirs() {
        let qi = format!("{QI_SMALL}\n{FIREFOX_QI}");
        let runner = full_runner()
            .with("pacman -Qi", &qi, 0)
            // The curated pair exists on both sides…
            .with("du -sb /home/t/.mozilla", "1200\t/home/t/.mozilla\n", 0)
            .with(
                "du -sb /home/t/.var/app/org.mozilla.firefox/.mozilla",
                "300\t/home/t/.var/app/org.mozilla.firefox/.mozilla\n",
                0,
            )
            // …one XDG guess exists too. Everything unmocked "fails" = absent.
            .with(
                "du -sb /home/t/.cache/firefox",
                "77\t/home/t/.cache/firefox\n",
                0,
            );
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            Some(Path::new("/home/t")),
            None,
        );
        assert_eq!(scan.profile_dir_sizes.get("~/.mozilla"), Some(&1200));
        assert_eq!(
            scan.profile_dir_sizes
                .get("~/.var/app/org.mozilla.firefox/.mozilla"),
            Some(&300)
        );
        assert_eq!(scan.profile_dir_sizes.get("~/.cache/firefox"), Some(&77));
        assert!(
            !scan.profile_dir_sizes.contains_key("~/.config/firefox"),
            "missing dirs must be absent"
        );
    }

    #[test]
    fn migration_probe_skips_without_a_home_dir_or_overlaps() {
        // No home dir → nothing measured even with an overlap present.
        let qi = format!("{QI_SMALL}\n{FIREFOX_QI}");
        let runner = full_runner().with("pacman -Qi", &qi, 0);
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        assert!(scan.profile_dir_sizes.is_empty());

        // No overlaps (stock fixtures) → no du probes issued at all.
        let scan = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            Some(Path::new("/home/t")),
            None,
        );
        assert!(scan.profile_dir_sizes.is_empty());
    }

    #[test]
    fn profile_sizes_empty_without_a_base_dir() {
        let scan = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        assert!(scan.flatpak_profile_sizes.is_empty());
    }

    const QM_FIXTURE: &str = include_str!("../../tests/fixtures/aur/qm.txt");
    /// A package built on this machine, captured from a real system: makepkg
    /// signs nothing and claims nobody, which is what tells it apart from a
    /// package a repository shipped (#77).
    const QI_LOCAL: &str = include_str!("../../tests/fixtures/pacman/qi_local_build.txt");
    const QUA_FIXTURE: &str = include_str!("../../tests/fixtures/aur/qua.txt");

    #[test]
    fn df_reports_backing_device_and_available_bytes() {
        let raw = include_str!("../../tests/fixtures/pacman/df_source.txt");
        let runner = MockRunner::new().with("df -B1 --output=source,avail -- /cache", raw, 0);
        let (bytes, source) = super::volume_space(&runner, "/cache").unwrap();
        assert_eq!(source, "/dev/nvme0n1p7");
        assert_eq!(
            bytes,
            raw.split_whitespace()
                .last()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        );
    }

    #[test]
    fn holds_require_complete_repo_absence_even_for_equal_versions() {
        for (list, exit, allowed) in [
            ("core bash 5", 0, true),
            ("core antigravity 2.11.0-1", 0, false),
            ("core bash 5", 1, false),
            ("core bash 5\nbroken", 0, false),
            ("", 0, false),
        ] {
            let runner = full_runner()
                .with("pacman -Qi", QI_LOCAL, 0)
                .with("pacman -Qm", "antigravity 2.11.0-1\n", 0)
                .with("pacman -Sl", list, exit)
                .with("paru -Qua", "", 1);
            let scan = assemble(
                &runner,
                &Config::default(),
                Availability {
                    pacman: true,
                    flatpak: false,
                    checkupdates: true,
                    cargo: false,
                    simple: 0,
                },
                HC::Detected(aur::AurHelper::Paru),
                None,
                None,
            );
            assert_eq!(scan.aur_only.contains("antigravity"), allowed, "{list}");
        }
    }

    #[test]
    fn foreign_packages_move_to_the_aur_source_with_updates() {
        // The foreign package has to look built-here, or it is a package from
        // a repo that went away rather than an AUR one (#77).
        let runner = full_runner()
            .with("pacman -Qi", &format!("{QI_SMALL}\n{QI_LOCAL}"), 0)
            .with("pacman -Qm", "antigravity 2.11.0-1\n", 0)
            .with("paru -Qua", "antigravity 2.11.0-1 -> 2.12.0-1\n", 0);
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::Detected(aur::AurHelper::Paru),
            None,
            None,
        );
        let local = scan
            .packages
            .iter()
            .find(|p| p.name == "antigravity")
            .unwrap();
        assert_eq!(local.source_id, SourceId::aur());
        assert!(local.foreign, "the -Qm pass marks it");
        // Non-foreign packages stay pacman.
        let alac = scan
            .packages
            .iter()
            .find(|p| p.name == "alacritty")
            .unwrap();
        assert_eq!(alac.source_id, SourceId::pacman());
        // The aur update landed with its source.
        assert!(
            scan.updates
                .iter()
                .any(|u| u.package_name == "antigravity" && u.source_id == SourceId::aur()),
            "{:?}",
            scan.updates
                .iter()
                .map(|u| &u.package_name)
                .collect::<Vec<_>>()
        );
        // Source row: available (paru present).
        let aur = scan
            .sources
            .iter()
            .find(|s| s.id == SourceId::aur())
            .unwrap();
        assert!(aur.available);
    }

    #[test]
    fn the_scan_records_which_helper_it_used_and_calls_that_one() {
        // yay is the helper; the runner only answers `yay -Qua`, so a scan
        // that reached for paru would produce no updates at all.
        let runner = MockRunner::new()
            .with("pacman -Qi", QI_SMALL, 0)
            .with("pacman -Qm", "bash 5.2-1\n", 0)
            .with("yay -Qua", QUA_FIXTURE, 0);
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: false,
                checkupdates: false,
                cargo: false,
                simple: 0,
            },
            HC::Detected(aur::AurHelper::Yay),
            None,
            None,
        );
        assert_eq!(scan.aur_helper.helper(), Some(aur::AurHelper::Yay));
        assert!(
            scan.updates.iter().any(|u| u.source_id == SourceId::aur()),
            "yay -Qua should have produced aur updates"
        );
    }

    #[test]
    fn no_helper_is_recorded_as_none_and_the_source_is_unavailable() {
        let runner =
            MockRunner::new()
                .with("pacman -Qi", QI_SMALL, 0)
                .with("pacman -Qm", "bash 5.2-1\n", 0);
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: false,
                checkupdates: false,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        assert_eq!(scan.aur_helper.helper(), None);
        let aur_source = scan
            .sources
            .iter()
            .find(|s| s.id == SourceId::aur())
            .expect("aur source");
        assert!(!aur_source.available, "no helper → aur shows as not found");
        assert!(!scan.updates.iter().any(|u| u.source_id == SourceId::aur()));
    }

    #[test]
    fn missing_paru_lists_foreign_packages_but_no_updates() {
        let runner = full_runner()
            .with("pacman -Qi", &format!("{QI_SMALL}\n{QI_LOCAL}"), 0)
            .with("pacman -Qm", "antigravity 2.11.0-1\n", 0);
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        let local = scan
            .packages
            .iter()
            .find(|p| p.name == "antigravity")
            .unwrap();
        assert_eq!(
            local.source_id,
            SourceId::aur(),
            "labeling works without paru"
        );
        assert!(!scan.updates.iter().any(|u| u.source_id == SourceId::aur()));
        let aur = scan
            .sources
            .iter()
            .find(|s| s.id == SourceId::aur())
            .unwrap();
        assert!(!aur.available, "paru missing → aur shows not found");
    }

    #[test]
    fn sources_aur_false_keeps_foreign_under_pacman() {
        let mut config = Config::default();
        config.sources.aur = false;
        let runner = full_runner().with("pacman -Qm", "bash 5.2-1\n", 0);
        let scan = assemble(
            &runner,
            &config,
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::Detected(aur::AurHelper::Paru),
            None,
            None,
        );
        let bash = scan.packages.iter().find(|p| p.name == "bash").unwrap();
        assert_eq!(bash.source_id, SourceId::pacman());
        assert!(!scan.sources.iter().any(|s| s.id == SourceId::aur()));
    }

    #[test]
    fn aur_fixtures_parse_end_to_end() {
        let runner =
            full_runner()
                .with("pacman -Qm", QM_FIXTURE, 0)
                .with("paru -Qua", QUA_FIXTURE, 0);
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::Detected(aur::AurHelper::Paru),
            None,
            None,
        );
        // None of the live foreign names exist in QI_SMALL — no relabels,
        // but the updates still land under aur.
        assert_eq!(
            scan.updates
                .iter()
                .filter(|u| u.source_id == SourceId::aur())
                .count(),
            2
        );
    }

    #[test]
    fn app_sizes_count_only_finished_ones_and_skip_runtimes() {
        let app = |name: &str, runtime| {
            let mut p = flatpak_pkg(name, "1", SourceId::flatpak());
            p.runtime = runtime;
            p
        };
        let seen = std::sync::Mutex::new(Vec::new());
        let runner = MockRunner::new().with("du -sb /apps/a", "5 /apps/a", 0);
        let sizes = gather_profile_sizes(
            &runner,
            Some(Path::new("/apps")),
            &[app("a", false), app("gl", true), app("b", false)],
            &|done, all| seen.lock().expect("lock").push((done, all)),
        );
        // Nothing was measured when the first one starts, and the last count
        // is one short: the lane lands instead of sitting at 2/2.
        assert_eq!(*seen.lock().expect("lock"), [(0, 2), (1, 2)]);
        assert_eq!(sizes.len(), 1);
    }

    #[test]
    fn each_lane_names_its_phases_in_order() {
        let seen = std::sync::Mutex::new(Vec::new());
        let scan = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            Some(Path::new("/home/u")),
            Some(&|event| {
                if let Progress::Phase(id, phase) = event {
                    seen.lock().expect("lock").push((id, phase));
                }
            }),
        );
        let seen = seen.into_inner().expect("lock");
        let of = |id: SourceId| -> Vec<Phase> {
            seen.iter()
                .filter(|(i, _)| *i == id)
                .map(|(_, p)| *p)
                .collect()
        };
        assert_eq!(of(SourceId::pacman()), [Phase::Checking]);
        let flatpak = of(SourceId::flatpak());
        assert_eq!(flatpak[0], Phase::Checking);
        assert!(
            matches!(flatpak[1], Phase::Measuring(0, _)),
            "sizes come after the check: {flatpak:?}"
        );
        // Every check that ended has a time for the next scan to show.
        assert!(scan.check_ms.contains_key("pacman") && scan.check_ms.contains_key("flatpak"));
        assert!(!scan.check_ms.contains_key("aur"));
        // No helper, so nobody asked the AUR anything.
        assert!(of(SourceId::aur()).is_empty());
    }

    #[test]
    fn the_scan_reports_its_sources_before_it_counts_anything() {
        // The first partial is what replaces the cold-start splash: rows on
        // screen, no numbers yet.
        let seen = std::sync::Mutex::new(Vec::new());
        let scan = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            Some(&|event| {
                if let Progress::Partial(scan) = event {
                    seen.lock().expect("lock").push(scan);
                }
            }),
        );
        let seen = seen.into_inner().expect("lock");
        let first = seen.first().expect("a partial before any lane lands");
        assert!(!first.sources.is_empty(), "the sources are known at once");
        assert!(
            first.sources.iter().all(|s| s.last_scanned.is_none()),
            "nothing has reported yet"
        );
        assert!(first.packages.is_empty(), "and nothing is counted yet");
        // By the end every lane has reported, and the last partial matches
        // what the caller gets back.
        let last = seen.last().expect("a final partial");
        assert_eq!(last.packages.len(), scan.packages.len());
        // Every source this run actually scanned has reported. Cargo is off
        // in this fixture, so it never does — and must not claim otherwise.
        assert!(
            last.sources
                .iter()
                .filter(
                    |s| s.id != SourceId::cargo() && !SIMPLE.iter().any(|r| r.id == s.id.as_str())
                )
                .all(|s| s.last_scanned.is_some()),
            "a scanned source failed to report"
        );
        assert!(
            last.sources
                .iter()
                .filter(|s| s.id == SourceId::cargo())
                .all(|s| s.last_scanned.is_none()),
            "a source that was never scanned claimed it had been"
        );
    }

    #[test]
    fn a_source_is_only_marked_scanned_once_its_own_data_has_settled() {
        // pacman's list is not final until `pacman -Qm` lands: relabelling
        // moves locally built foreign packages to the aur source, and a count
        // published before that would include them and then drop.
        let lanes = Lanes {
            pacman: true,
            aur: true,
            flatpak: true,
            cargo: false,
            simple: 0,
        };
        let mut parts = Parts::default();
        assert!(!parts.pacman_done(lanes), "nothing has landed");

        parts.pacman = Some((Vec::new(), Vec::new()));
        assert!(
            !parts.pacman_done(lanes),
            "-Qi alone is not enough while the aur source exists"
        );

        parts.foreign = Some(Default::default());
        assert!(
            !parts.pacman_done(lanes),
            "what the repos offer is part of pacman's own answer (#78)"
        );

        parts.offers = Some(Vec::new());
        assert!(parts.pacman_done(lanes), "-Qm and -Sl settle it");
        assert!(
            !parts.aur_done(lanes),
            "the aur still owes its update check"
        );

        parts.aur_updates = Some(Vec::new());
        assert!(parts.aur_done(lanes));
        assert!(!parts.flatpak_done(lanes), "flatpak is its own lane");
    }

    #[test]
    fn a_source_that_is_not_being_scanned_never_holds_the_others_up() {
        // With the aur source off, pacman settles on `-Qi` alone.
        let lanes = Lanes {
            pacman: true,
            aur: false,
            flatpak: false,
            cargo: false,
            simple: 0,
        };
        let parts = Parts {
            pacman: Some((Vec::new(), Vec::new())),
            offers: Some(Vec::new()),
            ..Default::default()
        };
        assert!(parts.pacman_done(lanes));
        assert!(parts.aur_done(lanes), "a lane that never runs is not owed");
        assert!(parts.flatpak_done(lanes));
    }

    #[test]
    fn assemble_full_pipeline_combines_both_sources() {
        let scan = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        // pacman + aur + flatpak + cargo, plus one row per simple source.
        // Flatpak is one source: one tool updates both installations.
        assert_eq!(scan.sources.len(), 4 + SIMPLE.len());
        // Everything available except aur (no paru in this fixture).
        // Everything available except aur (no helper in this fixture) and
        // cargo (the fixture does not enable it, so its binary was never
        // probed for).
        assert!(scan.sources.iter().all(|s| {
            s.available
                || [SourceId::aur(), SourceId::cargo()].contains(&s.id)
                || SIMPLE.iter().any(|r| r.id == s.id.as_str())
        }));
        // 3 pacman packages + 3 flatpak apps
        assert_eq!(scan.packages.len(), 6);
        // 4 pacman updates + 2 flatpak updates
        assert_eq!(scan.updates.len(), 6);
        assert_eq!(scan.cache_sizes.pacman_cache_bytes, Some(12345));
        assert_eq!(scan.schema_version, SCHEMA_VERSION);
    }

    /// brew's scan runs with `HOMEBREW_NO_AUTO_UPDATE=1`, so its count is
    /// read against whatever index was last fetched: real, but a floor (#17).
    /// The fixtures are a real Linuxbrew prefix whose cached index found
    /// nothing outdated — the "0 updates" nobody checked.
    #[test]
    fn brew_zero_from_a_cached_index_is_a_floor_not_up_to_date() {
        let brew_bit = SIMPLE
            .iter()
            .position(|r| r.id == "brew")
            .expect("brew row");
        let runner = full_runner()
            .with(
                "env HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ENV_HINTS=1 brew list --versions",
                include_str!("../../tests/fixtures/brew/list-versions.txt"),
                0,
            )
            .with(
                "env HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ENV_HINTS=1 brew outdated --verbose",
                include_str!("../../tests/fixtures/brew/outdated-verbose-empty.txt"),
                0,
            );
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 1 << brew_bit,
            },
            HC::None,
            None,
            None,
        );
        let brew = scan
            .sources
            .iter()
            .find(|s| s.id == SourceId::brew())
            .expect("brew source");
        assert!(brew.counts_floor());
        assert_eq!(
            scan.packages
                .iter()
                .filter(|p| p.source_id == SourceId::brew())
                .count(),
            10
        );
        assert!(!scan.updates.iter().any(|u| u.source_id == SourceId::brew()));
    }

    #[test]
    fn brew_counts_are_marked_as_read_from_a_cached_index() {
        let brew_bit = SIMPLE
            .iter()
            .position(|r| r.id == "brew")
            .expect("brew row");
        let runner = full_runner()
            .with(
                "env HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ENV_HINTS=1 brew list --versions",
                "gcc 15.2.0_1\nxz 5.8.2 5.8.3\n",
                0,
            )
            .with(
                "env HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ENV_HINTS=1 brew outdated --verbose",
                "gcc (15.2.0_1) < 16.2.0\n",
                0,
            );
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 1 << brew_bit,
            },
            HC::None,
            None,
            None,
        );
        let brew = scan
            .sources
            .iter()
            .find(|s| s.id == SourceId::brew())
            .expect("brew source");
        assert!(brew.available);
        assert!(!brew.accurate_updates);
        assert!(brew.counts_floor());
        // The updates it did find are still real and still listed.
        assert_eq!(
            scan.updates
                .iter()
                .filter(|u| u.source_id == SourceId::brew())
                .count(),
            1
        );
    }

    #[test]
    fn accurate_updates_flag_follows_checkupdates_availability() {
        let with = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        let pacman = with
            .sources
            .iter()
            .find(|s| s.id == SourceId::pacman())
            .unwrap();
        assert!(pacman.accurate_updates);

        let without = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: false,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        let pacman = without
            .sources
            .iter()
            .find(|s| s.id == SourceId::pacman())
            .unwrap();
        assert!(!pacman.accurate_updates);
        // Flatpak counts are always from the remote — always accurate.
        assert!(
            without
                .sources
                .iter()
                // Cargo's accuracy follows `cargo-update`, which is its own
                // question — this one is about checkupdates.
                // brew and fwupd read cached indexes (#17).
                .filter(|s| s.id != SourceId::pacman() && s.id != SourceId::cargo())
                .all(|s| s.accurate_updates
                    == crate::providers::simple::for_kind(&s.kind)
                        .is_none_or(|r| r.refresh.is_none()))
        );
    }

    #[test]
    fn assemble_respects_disabled_pacman_source() {
        let mut config = Config::default();
        config.sources.pacman = false;
        let scan = assemble(
            &full_runner(),
            &config,
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        assert!(scan.sources.iter().all(|s| s.id != SourceId::pacman()));
        assert!(
            scan.packages
                .iter()
                .all(|p| p.source_id != SourceId::pacman())
        );
        // No pacman source => no pacman cache size gathered.
        assert_eq!(scan.cache_sizes.pacman_cache_bytes, None);
    }

    #[test]
    fn excluding_a_flatpak_scope_hides_its_packages_not_the_source() {
        // The include knobs used to add or drop a source row. Flatpak is one
        // source now, so they filter packages — same knob, same meaning.
        let mut config = Config::default();
        config.scan.flatpak_include_system = false;
        let scan = assemble(
            &full_runner(),
            &config,
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        assert!(
            scan.sources.iter().any(|s| s.id == SourceId::flatpak()),
            "the source stays: flatpak is still installed and still updates"
        );
        let flatpaks: Vec<&Package> = scan
            .packages
            .iter()
            .filter(|p| p.source_id == SourceId::flatpak())
            .collect();
        assert!(!flatpaks.is_empty(), "user-scope apps still list");
        assert!(
            flatpaks
                .iter()
                .all(|p| p.scope != Some(FlatpakScope::System)),
            "system-scope apps are excluded"
        );
        // An update for a hidden package would be an update the plan could
        // never carry out.
        assert!(
            scan.updates
                .iter()
                .all(|u| u.source_id != SourceId::flatpak()
                    || scan.packages.iter().any(|p| p.name == u.package_name)),
            "no orphaned flatpak update survived the filter"
        );
    }

    #[test]
    fn assemble_isolates_a_failing_provider() {
        // pacman installed-scan fails; flatpak still succeeds.
        let runner = MockRunner::new()
            .with("pacman -Qi", "", 1)
            .with("checkupdates --nocolor", "", 1)
            .with(FP_LIST_KEY, FP_LIST, 0)
            .with(FP_RUNTIME_KEY, "", 0)
            .with(FP_UPDATES_KEY, FP_UPDATES, 0);
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        assert!(
            scan.sources
                .iter()
                .find(|s| s.id == SourceId::pacman())
                .is_some_and(|s| s.scan_error.is_some()),
            "a failed pacman lane must not be a clean zero"
        );
        assert!(
            scan.sources
                .iter()
                .find(|s| s.id == SourceId::flatpak())
                .is_some_and(|s| s.scan_error.is_none()),
            "flatpak's healthy result survives"
        );
        assert!(
            scan.packages
                .iter()
                .all(|p| p.source_id != SourceId::pacman())
        );
        assert_eq!(scan.packages.len(), 3); // flatpak apps survived
        assert!(scan.sources.iter().any(|s| s.id == SourceId::pacman()));
    }

    #[test]
    fn assemble_skips_unavailable_binaries() {
        let scan = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: false,
                flatpak: false,
                checkupdates: false,
                cargo: false,
                simple: 0,
            },
            HC::None,
            None,
            None,
        );
        assert!(scan.packages.is_empty());
        assert!(scan.updates.is_empty());
        assert_eq!(scan.cache_sizes.pacman_cache_bytes, None);
        // Sources are still listed (per config) but marked unavailable.
        assert!(scan.sources.iter().all(|s| !s.available));
    }

    #[test]
    fn a_package_with_a_running_program_is_in_use() {
        let proc = std::env::temp_dir().join(format!("paclens-in-use-{}", std::process::id()));
        for pid in ["10", "20"] {
            std::fs::create_dir_all(proc.join(pid)).unwrap();
        }
        std::os::unix::fs::symlink("/usr/bin/wm (deleted)", proc.join("10/exe")).unwrap();
        std::fs::write(proc.join("20/cmdline"), "/usr/bin/daemon\0--flag\0").unwrap();
        let runner = MockRunner::new()
            .with("pacman -Ql wm", "wm /usr/bin/\nwm /usr/bin/wm\n", 0)
            .with("pacman -Ql daemon", "daemon /usr/bin/daemon\n", 0)
            .with("pacman -Ql idle", "idle /usr/bin/idle\n", 0)
            .with("pacman -Ql gone", "", 1);
        let why = |name| super::in_use_at(&runner, name, &proc);
        assert_eq!(why("wm").unwrap(), "wm stays: /usr/bin/wm is running");
        assert!(why("daemon").unwrap().contains("/usr/bin/daemon"));
        assert_eq!(why("idle"), None);
        assert!(why("gone").unwrap().contains("cannot tell"));
        std::fs::remove_dir_all(&proc).unwrap();
    }

    #[test]
    fn parse_paccache_saved_reads_both_endings() {
        assert_eq!(
            parse_paccache_saved("==> no candidate packages found for pruning\n"),
            Some(0)
        );
        assert_eq!(
            parse_paccache_saved(
                "==> finished dry run: 30 candidates (disk space saved: 806.97 MiB)\n"
            ),
            Some((806.97 * 1024.0 * 1024.0) as u64)
        );
        assert_eq!(
            parse_paccache_saved("==> finished dry run: 2 candidates (disk space saved: 1.20 GiB)"),
            Some((1.2 * 1024.0 * 1024.0 * 1024.0) as u64)
        );
        assert_eq!(parse_paccache_saved("garbage"), None);
        assert_eq!(parse_paccache_saved(""), None);
    }

    #[test]
    fn cache_sizes_include_reclaimable_and_the_aur_build_cache() {
        let runner = full_runner()
            .with(
                "paccache -dk3",
                "==> finished dry run: 3 candidates (disk space saved: 100.00 MiB)\n",
                0,
            )
            .with(
                "du -sb /home/t/.cache/paru",
                "9000000000\t/home/t/.cache/paru\n",
                0,
            );
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::Detected(aur::AurHelper::Paru),
            Some(Path::new("/home/t")),
            None,
        );
        assert_eq!(
            scan.cache_sizes.pacman_cache_reclaimable_bytes,
            Some(100 * 1024 * 1024)
        );
        assert_eq!(scan.cache_sizes.aur_cache_bytes, Some(9_000_000_000));

        // paccache or the build cache dir missing → honest None.
        let scan = assemble(
            &full_runner(),
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::Detected(aur::AurHelper::Paru),
            None,
            None,
        );
        assert_eq!(scan.cache_sizes.pacman_cache_reclaimable_bytes, None);
        assert_eq!(scan.cache_sizes.aur_cache_bytes, None);
    }

    /// The build cache measured is the one belonging to the helper actually in
    /// use. A yay user's `~/.cache/yay` is what counts; paru's directory is not
    /// consulted, and a `du` mock for it going unused proves the point.
    #[test]
    fn the_build_cache_measured_follows_the_detected_helper() {
        let runner = full_runner()
            .with("du -sb /home/t/.cache/yay", "700\t/home/t/.cache/yay\n", 0)
            .with(
                "du -sb /home/t/.cache/paru",
                "9000000000\t/home/t/.cache/paru\n",
                0,
            );
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::Detected(aur::AurHelper::Yay),
            Some(Path::new("/home/t")),
            None,
        );
        assert_eq!(scan.cache_sizes.aur_cache_bytes, Some(700));
    }

    /// With no helper there is no build cache to attribute, so the figure is
    /// absent rather than paru's — a number for a tool the user does not have
    /// would be exactly the kind of dishonest total design §3 forbids.
    #[test]
    fn no_helper_means_no_build_cache_figure() {
        let runner = full_runner().with(
            "du -sb /home/t/.cache/paru",
            "9000000000\t/home/t/.cache/paru\n",
            0,
        );
        let scan = assemble(
            &runner,
            &Config::default(),
            Availability {
                pacman: true,
                flatpak: true,
                checkupdates: true,
                cargo: false,
                simple: 0,
            },
            HC::None,
            Some(Path::new("/home/t")),
            None,
        );
        assert_eq!(scan.cache_sizes.aur_cache_bytes, None);
    }

    #[test]
    fn parse_du_bytes_reads_leading_field() {
        assert_eq!(
            parse_du_bytes("5986725560\t/var/cache/pacman/pkg/\n"),
            Some(5_986_725_560)
        );
        assert_eq!(parse_du_bytes(""), None);
        assert_eq!(parse_du_bytes("not-a-number /path"), None);
    }

    fn flatpak_pkg(name: &str, version: &str, scope: SourceId) -> Package {
        Package {
            installation: None,
            flatpak_ref: None,
            repo_version: None,
            scope: None,
            name: name.to_string(),
            version: version.to_string(),
            source_id: scope,
            install_reason: InstallReason::Unknown,
            size_bytes: None,
            description: None,
            depends_on: Vec::new(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: Vec::new(),
            runtime: false,
            foreign: false,
            signed: true,
            packager: None,
        }
    }

    #[test]
    fn reconcile_fills_scope_and_current_version() {
        let installed = vec![flatpak_pkg(
            "org.mozilla.firefox",
            "128.0",
            SourceId::flatpak(),
        )];
        let mut updates = vec![PendingUpdate {
            package_name: "org.mozilla.firefox".to_string(),
            current_version: String::new(),
            available_version: "129.0".to_string(),
            source_id: SourceId::flatpak(),
            size: Default::default(),
        }];
        reconcile_flatpak_updates(&mut updates, &installed);
        assert_eq!(updates[0].source_id, SourceId::flatpak());
        assert_eq!(updates[0].current_version, "128.0");
        let other = flatpak_pkg("org.mozilla.firefox", "127.0", SourceId::flatpak());
        reconcile_flatpak_updates(&mut updates, &[installed[0].clone(), other]);
        assert!(updates[0].current_version.is_empty());
    }

    #[test]
    fn a_flatpak_size_becomes_a_change_only_when_it_is_exact() {
        let net = |old: u64, new: i64, copies: usize| {
            let mut pkg = flatpak_pkg("a.b.C", "1", SourceId::flatpak());
            pkg.size_bytes = Some(old);
            let mut updates = vec![PendingUpdate {
                package_name: "a.b.C".into(),
                current_version: String::new(),
                available_version: "2".into(),
                source_id: SourceId::flatpak(),
                size: crate::model::UpdateSize {
                    download: None,
                    net: Some(new),
                },
            }];
            reconcile_flatpak_updates(&mut updates, &vec![pkg; copies]);
            updates[0].size.net
        };
        assert_eq!(net(12_900_000, 12_000_000, 1), Some(-900_000));
        assert_eq!(net(1_100_000_000, 1_200_000_000, 1), None);
        assert_eq!(net(12_900_000, 12_000_000, 2), None);
        assert_eq!(net(12_900_000, 12_000_000, 0), None);
    }

    #[test]
    fn reconcile_leaves_unmatched_update_untouched() {
        let mut updates = vec![PendingUpdate {
            package_name: "org.unknown.App".to_string(),
            current_version: String::new(),
            available_version: "2.0".to_string(),
            source_id: SourceId::flatpak(),
            size: Default::default(),
        }];
        reconcile_flatpak_updates(&mut updates, &[]);
        assert_eq!(updates[0].source_id, SourceId::flatpak());
        assert_eq!(updates[0].current_version, "");
    }
    #[test]
    fn failed_size_probes_discard_subtotals() {
        let r = full_runner()
            .with(DU_KEY, "123 /cache", 1)
            .with(
                "paccache -dk3",
                "==> no candidate packages found for pruning",
                1,
            )
            .with("du -sb /home/t/.cache/paru", "45 /cache", 1);
        assert_eq!(
            gather_cache_sizes(
                &r,
                true,
                Some(aur::AurHelper::Paru),
                Some(Path::new("/home/t")),
                &Default::default(),
            ),
            CacheSizes {
                paccache: "paccache -rk3".into(),
                ..CacheSizes::default()
            }
        );
    }

    #[test]
    fn the_cache_figure_is_measured_for_the_command_it_sits_next_to() {
        let saved =
            |n: u32| format!("==> finished dry run: 9 candidates (disk space saved: {n}.00 MiB)");
        // 100 for everything past two versions, 30 of it from packages that
        // are gone; dropping those entirely frees 50.
        let r = MockRunner::new()
            .with("paccache -dk2", &saved(100), 0)
            .with("paccache -duk0", &saved(50), 0)
            .with("paccache -duk2", &saved(30), 0);
        let sizes = |old, gone| {
            let cleanup = crate::config::schema::Cleanup {
                keep_old_packages: old,
                keep_uninstalled_packages: gone,
                ..Default::default()
            };
            let s = gather_cache_sizes(&r, true, None, None, &cleanup);
            let mib = s.pacman_cache_reclaimable_bytes.map(|b| b >> 20);
            (s.paccache, mib)
        };
        assert_eq!(
            sizes(2, 0),
            ("paccache -rk2 && paccache -ruk0".into(), Some(120))
        );
        assert_eq!(sizes(2, 2), ("paccache -rk2".into(), Some(100)));
        assert_eq!(sizes(2, 9), ("paccache -rk2".into(), Some(100)));
        // One of the two counts missing is no figure, not half of one.
        assert_eq!(sizes(2, 1).1, None);
    }

    #[test]
    fn build_deps_come_from_the_clones_of_installed_aur_packages() -> std::io::Result<()> {
        let home = std::env::temp_dir().join(format!("paclens-builddeps-{}", std::process::id()));
        let info = "pkgbase = foo\n\tmakedepends = cmake>=3\n\tmakedepends_x86_64 = nasm\n\tcheckdepends = bats\n\tdepends = qt6\n\npkgname = foo\n";
        for (clone, name) in [("foo", "foo"), ("gone", "gone"), ("repo", "repo")] {
            let dir = home.join(".cache/paru/clone").join(clone);
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join(".SRCINFO"), info.replace("foo", name))?;
        }
        std::fs::create_dir_all(home.join(".cache/paru/clone/empty"))?;
        let packages = [
            flatpak_pkg("foo", "1", SourceId::aur()),
            flatpak_pkg("repo", "1", SourceId::pacman()),
        ];
        let deps = read_build_deps(aur::AurHelper::Paru, &home, &packages);
        assert_eq!(
            deps.into_iter().collect::<Vec<_>>(),
            [(
                "foo".into(),
                vec!["bats".into(), "cmake".into(), "nasm".into()]
            )]
        );
        assert!(read_build_deps(aur::AurHelper::Pikaur, &home, &packages).is_empty());
        std::fs::remove_dir_all(home)
    }
}
