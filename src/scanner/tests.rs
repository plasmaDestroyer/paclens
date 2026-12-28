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
const FP_LIST_KEY: &str =
    "flatpak list --app --columns=application,name,version,origin,installation,runtime,size,ref";
const FP_RUNTIME_KEY: &str = "flatpak list --runtime --columns=application,name,version,origin,installation,runtime,size,ref";
const FP_UPDATES_KEY: &str =
    "flatpak remote-ls --updates --columns=application,version,download-size,installed-size";
const DU_KEY: &str = "du -sb --exclude=download-* /var/cache/pacman/pkg/";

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
    let runner = full_runner()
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
            .filter(|s| s.id != SourceId::cargo() && !SIMPLE.iter().any(|r| r.id == s.id.as_str()))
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
                == crate::providers::simple::for_kind(&s.kind).is_none_or(|r| r.refresh.is_none()))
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
