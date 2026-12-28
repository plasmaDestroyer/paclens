use super::*;

pub(super) fn pacman_estimate(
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

pub(super) fn archive_names(dir: &Path) -> std::io::Result<Vec<String>> {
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

/// Measure the migration advisory's candidate dirs (`~/`-relative paths from
/// the pure probe). Dirs that don't exist (du fails) are simply absent.
/// ponytail: du -sb per dir — a probed Steam library takes seconds; fine
/// because it only runs for apps installed on *both* sides.
pub(super) fn measure_profile_dirs(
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
pub(super) fn gather_cache_sizes(
    runner: &dyn CommandRunner,
    pacman_available: bool,
    aur_helper: Option<aur::AurHelper>,
    home: Option<&Path>,
    cleanup: &crate::config::schema::Cleanup,
) -> CacheSizes {
    let pacman_cache_bytes = pacman_available
        .then(|| {
            // What pacman is downloading right now is root's alone to read.
            let skip = "--exclude=download-*";
            runner.run("du", &["-sb", skip, PACMAN_CACHE_DIR])
        })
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
pub(super) fn read_build_deps(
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
pub(super) fn parse_du_bytes(stdout: &str) -> Option<u64> {
    stdout.split_whitespace().next()?.parse().ok()
}

/// paccache's dry run ends in either `==> no candidate packages found for
/// pruning` (nothing to reclaim) or `==> finished dry run: N candidates
/// (disk space saved: 806.97 MiB)`. Anything else is unparseable → `None`.
pub(super) fn parse_paccache_saved(output: &str) -> Option<u64> {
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
pub(super) fn gather_profile_sizes(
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
