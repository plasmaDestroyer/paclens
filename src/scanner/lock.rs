use super::*;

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

/// [`probe_db_lock`] against any lock path and `/proc` tree: the seam the
/// tests use. A read that fails for any reason but the process exiting
/// counts as not seeing, never as "nothing there" — a failed look must not
/// come out as "likely stale".
pub(super) fn probe_db_lock_at(lock: &Path, proc_root: &Path) -> crate::analyzer::dblock::DbLock {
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
pub(super) fn gone(path: &Path) -> bool {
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

pub(super) fn recheck_db_lock_at(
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
