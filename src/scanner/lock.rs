use super::*;

/// Never part of a scan: a cached "locked" would block an update for nothing. A custom `DBPath`
/// goes unseen, and pacman reports that lock itself.
pub fn probe_db_lock() -> crate::analyzer::dblock::DbLock {
    probe_db_lock_at(
        Path::new(crate::analyzer::dblock::LOCK_PATH),
        Path::new("/proc"),
    )
}

/// A read that fails for any reason but the process exiting counts as not seeing, never as "nothing
/// there".
pub fn probe_db_lock_at(lock: &Path, proc_root: &Path) -> crate::analyzer::dblock::DbLock {
    use crate::analyzer::dblock::{DbLock, LockProc, verdict};
    // A failed stat must not let an update start.
    match std::fs::symlink_metadata(lock) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return DbLock::Free,
        Err(_) => return DbLock::Unknown,
        Ok(_) => {}
    }
    // hidepid hides pid 1, and a container shows only its own processes. The host's pid namespace
    // has a fixed inode (PROC_PID_INIT_INO).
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

/// Any other failed stat must never read as a released lock.
pub(super) fn gone(path: &Path) -> bool {
    matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// `None` when nothing changed. Cheap, for every tick: a full probe only when a lock appeared or
/// its named holder exited.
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
