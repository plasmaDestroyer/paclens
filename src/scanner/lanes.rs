use super::*;

/// Cargo's own record of what it installed, if there is one.
///
/// `$CARGO_HOME` wins over `~/.cargo` — a user who moved it has moved the
/// record with it, and reading the default path would report someone else's
/// crates.
pub(super) fn read_cargo_record(home_dir: Option<&Path>) -> Option<String> {
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| home_dir.map(|h| h.join(".cargo")))?;
    std::fs::read_to_string(cargo_home.join(".crates.toml")).ok()
}

/// Which binaries were found on PATH. Passed in rather than probed, so the
/// whole pipeline is hermetically testable with a mock runner.
#[derive(Debug, Clone, Copy)]
pub(super) struct Availability {
    pub(super) pacman: bool,
    pub(super) flatpak: bool,
    pub(super) checkupdates: bool,
    pub(super) cargo: bool,
    /// One bit per row of `providers::simple::SIMPLE`.
    pub(super) simple: u32,
}

/// One bit per row of the simple-source table that `pick` accepts.
pub(super) fn simple_mask(pick: impl Fn(&SimpleSource) -> bool) -> u32 {
    SIMPLE
        .iter()
        .enumerate()
        .filter(|(_, s)| pick(s))
        .fold(0, |m, (i, _)| m | (1 << i))
}

/// What the flatpak lane produces: its packages, its updates, and the sizes
/// of the `~/.var/app` profiles it found along the way.
pub(super) type FlatpakLane = (
    Vec<Package>,
    Vec<PendingUpdate>,
    std::collections::HashMap<String, u64>,
);

/// What one lane has finished.
///
/// Lanes report as they land rather than all at the end, so the dashboard can
/// fill in a row at a time (design §13, 2026-09-09).
pub(super) enum LaneResult {
    /// Not a result yet: what the lane is doing.
    Phase(SourceId, Phase),
    InventoryError(SourceId, String),
    Error(SourceId, String),
    Pacman(Vec<Package>, Vec<PendingUpdate>),
    /// What every configured repo offers — `pacman -Sl`, local and cheap.
    RepoOffers(Vec<pacman::RepoOffer>, bool),
    RepoArch(pacman::RepoArch),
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
pub(super) struct Parts {
    pub(super) inventory_errors: std::collections::HashSet<SourceId>,
    pub(super) errors: std::collections::HashMap<SourceId, String>,
    pub(super) pacman: Option<(Vec<Package>, Vec<PendingUpdate>)>,
    pub(super) flatpak: Option<FlatpakLane>,
    pub(super) cargo: Option<(Vec<Package>, Vec<PendingUpdate>)>,
    /// Simple sources that have reported, by table row.
    pub(super) simple: std::collections::HashMap<usize, (Vec<Package>, Vec<PendingUpdate>)>,
    pub(super) offers: Option<Vec<pacman::RepoOffer>>,
    pub(super) offers_complete: bool,
    pub(super) repo_arch: pacman::RepoArch,
    pub(super) sizes: Option<CacheSizes>,
    pub(super) foreign: Option<std::collections::HashSet<String>>,
    pub(super) aur_updates: Option<Vec<PendingUpdate>>,
}

/// Which sources are being scanned at all, so "still out" can be told from
/// "never asked for".
#[derive(Clone, Copy)]
pub(super) struct Lanes {
    pub(super) pacman: bool,
    pub(super) aur: bool,
    pub(super) flatpak: bool,
    pub(super) cargo: bool,
    pub(super) simple: u32,
}

impl Parts {
    /// Has pacman's package list settled? It needs `-Qm` as well as `-Qi`:
    /// relabelling moves locally built foreign packages to the aur source, so
    /// counting pacman before that lands would count them twice and then
    /// correct downward.
    pub(super) fn pacman_done(&self, lanes: Lanes) -> bool {
        !lanes.pacman
            || (self.pacman.is_some()
                && self.offers.is_some()
                && (!lanes.aur || self.foreign.is_some()))
    }
    pub(super) fn aur_done(&self, lanes: Lanes) -> bool {
        !lanes.aur || (self.pacman_done(lanes) && self.aur_updates.is_some())
    }
    pub(super) fn flatpak_done(&self, lanes: Lanes) -> bool {
        !lanes.flatpak || self.flatpak.is_some()
    }
    pub(super) fn cargo_done(&self, lanes: Lanes) -> bool {
        !lanes.cargo || self.cargo.is_some()
    }
    pub(super) fn simple_done(&self, lanes: Lanes, i: usize) -> bool {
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
pub(super) fn assemble(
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

    let npm = lanes.simple & simple_mask(|s| s.kind == SourceKind::Npm) != 0;
    let ((news, mirror), npm_prefix) = std::thread::scope(|s| {
        // Neither advisory needs the inventory. Keep it off the source
        // channel so it cannot delay a row or trigger another snapshot.
        let advisories = s.spawn(|| network(runner, config, lanes.pacman));
        let npm_prefix = s.spawn(move || npm.then(|| crate::providers::npm::update_prefix(runner)));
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
            // What each repo serves, against what pacman accepts (#78).
            // The counts do not wait for it.
            let _ = offers_tx.send(LaneResult::RepoOffers(offers.clone(), complete));
            let arch = pacman::repo_arch(runner, &offers);
            let _ = offers_tx.send(LaneResult::RepoArch(arch));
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
                LaneResult::RepoArch(arch) => parts.repo_arch = arch,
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
        (
            advisories.join().unwrap_or_default(),
            npm_prefix.join().unwrap_or_default(),
        )
    });

    let mut scan = compose(&parts, &input);
    scan.kernel = read_running_kernel();
    (scan.pacfiles, scan.pacfiles_checked) = find_pacfiles(&config.cleanup.config_dirs);
    scan.news = news;
    scan.mirror = mirror;
    scan.npm_prefix = npm_prefix;
    if lanes.pacman
        && let Some(offers) = &parts.offers
    {
        scan.repo_arch = parts.repo_arch.clone();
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
pub(super) fn network(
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

/// Run one provider's scans, logging any failure and returning what survived.
pub(super) fn collect_provider<E: std::fmt::Display>(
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
