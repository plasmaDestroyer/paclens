use super::*;

pub(super) fn read_cargo_record(home_dir: Option<&Path>) -> Option<String> {
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| home_dir.map(|h| h.join(".cargo")))?;
    std::fs::read_to_string(cargo_home.join(".crates.toml")).ok()
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Availability {
    pub(super) distro: Distro,
    pub(super) system: bool,
    pub(super) flatpak: bool,
    pub(super) checkupdates: bool,
    pub(super) cargo: bool,
    /// One bit per row of `SIMPLE`.
    pub(super) simple: u32,
}

pub(super) fn simple_mask(pick: impl Fn(&SimpleSource) -> bool) -> u32 {
    SIMPLE
        .iter()
        .enumerate()
        .filter(|(_, s)| pick(s))
        .fold(0, |m, (i, _)| m | (1 << i))
}

pub(super) struct FlatpakLane {
    pub(super) packages: Vec<Package>,
    pub(super) updates: Vec<PendingUpdate>,
    /// Of each app's `~/.var/app` profile.
    pub(super) sizes: std::collections::HashMap<String, u64>,
    pub(super) unused: Vec<RuntimeRef>,
    pub(super) removes: Option<Vec<RuntimeRef>>,
}

pub(super) enum LaneResult {
    Phase(SourceId, Phase),
    InventoryError(SourceId, String),
    Error(SourceId, String),
    System(Vec<Package>, Vec<PendingUpdate>),
    RepoOffers(Vec<pacman::RepoOffer>, bool),
    RepoArch(pacman::RepoArch),
    Cargo(Vec<Package>, Vec<PendingUpdate>),
    /// Row of `SIMPLE`, packages, updates.
    Simple(usize, Vec<Package>, Vec<PendingUpdate>),
    Flatpak(FlatpakLane),
    Sizes(CacheSizes),
    /// `pacman -Qm`: fast, and pacman's own list has to wait for it.
    AurForeign(std::collections::HashSet<String>),
    AurUpdates(Vec<PendingUpdate>),
}

/// `None` means still out.
#[derive(Default)]
pub(super) struct Parts {
    pub(super) inventory_errors: std::collections::HashSet<SourceId>,
    pub(super) errors: std::collections::HashMap<SourceId, String>,
    pub(super) system: Option<(Vec<Package>, Vec<PendingUpdate>)>,
    pub(super) flatpak: Option<FlatpakLane>,
    pub(super) cargo: Option<(Vec<Package>, Vec<PendingUpdate>)>,
    /// By row of `SIMPLE`.
    pub(super) simple: std::collections::HashMap<usize, (Vec<Package>, Vec<PendingUpdate>)>,
    pub(super) offers: Option<Vec<pacman::RepoOffer>>,
    pub(super) offers_complete: bool,
    pub(super) repo_arch: pacman::RepoArch,
    pub(super) sizes: Option<CacheSizes>,
    pub(super) foreign: Option<std::collections::HashSet<String>>,
    pub(super) aur_updates: Option<Vec<PendingUpdate>>,
}

/// Tells "still out" from "never asked for".
#[derive(Clone, Copy)]
pub(super) struct Lanes {
    pub(super) system: bool,
    pub(super) aur: bool,
    pub(super) flatpak: bool,
    pub(super) cargo: bool,
    pub(super) simple: u32,
}

impl Parts {
    /// Needs `-Qm` too: foreign packages move to the aur, so an earlier count would drop.
    pub(super) fn system_done(&self, lanes: Lanes) -> bool {
        !lanes.system
            || (self.system.is_some()
                && self.offers.is_some()
                && (!lanes.aur || self.foreign.is_some()))
    }
    pub(super) fn aur_done(&self, lanes: Lanes) -> bool {
        !lanes.aur || (self.system_done(lanes) && self.aur_updates.is_some())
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

/// A source that errors is logged and skipped, never aborting the others.
pub(super) fn assemble(
    runner: &dyn CommandRunner,
    config: &Config,
    found: Availability,
    aur_helper: aur::HelperChoice,
    home_dir: Option<&Path>,
    progress: Option<&dyn Fn(Progress)>,
) -> ScanResult {
    let Availability {
        distro,
        system: system_available,
        flatpak: flatpak_available,
        checkupdates: checkupdates_available,
        cargo: cargo_available,
        simple: simple_available,
    } = found;
    let now = Utc::now();
    let flatpak_profile_dir = home_dir.map(|h| h.join(".var").join("app"));
    let flatpak_profile_dir = flatpak_profile_dir.as_deref();
    let lanes = Lanes {
        system: config.sources.pacman && system_available,
        flatpak: config.sources.flatpak && flatpak_available,
        aur: config.sources.aur && config.sources.pacman && system_available,
        cargo: config.sources.cargo && cargo_available,
        simple: simple_available & simple_mask(|s| (s.enabled)(config)),
    };

    if config.sources.pacman && !system_available {
        tracing::info!("pacman not found on PATH; skipping");
    }
    if config.sources.flatpak && !flatpak_available {
        tracing::info!("flatpak not found on PATH; skipping");
    }

    let mut parts = Parts::default();
    let mut checking: std::collections::HashMap<SourceId, std::time::Instant> = Default::default();
    let mut check_ms = std::collections::BTreeMap::new();
    let input = ComposeInput {
        now,
        config,
        distro,
        lanes,
        system_available,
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
        // Off the source channel, so they cannot delay a row or trigger another snapshot.
        let advisories = s.spawn(|| network(runner, config, lanes.system, distro));
        let npm_prefix = s.spawn(move || npm.then(|| crate::providers::npm::update_prefix(runner)));
        let (tx, rx) = std::sync::mpsc::channel::<LaneResult>();

        let system_tx = tx.clone();
        s.spawn(move || {
            if !lanes.system {
                return;
            }
            let provider = PacmanProvider::with_checkupdates(runner, checkupdates_available);
            let phase = |phase| {
                let _ = system_tx.send(LaneResult::Phase(SourceId::pacman(), phase));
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
                let _ = system_tx.send(error);
            }
            let _ = system_tx.send(LaneResult::System(pkgs, ups));
        });

        let flatpak_tx = tx.clone();
        s.spawn(move || {
            if !lanes.flatpak {
                return;
            }
            let phase = |phase| {
                let _ = flatpak_tx.send(LaneResult::Phase(SourceId::flatpak(), phase));
            };
            let provider = FlatpakProvider::new(runner);
            let (pkgs, ups, error) = collect_provider(
                provider.scan_installed(),
                || {
                    phase(Phase::Checking);
                    provider.scan_updates()
                },
                SourceId::flatpak(),
            );
            if let Some(error) = error {
                let _ = flatpak_tx.send(error);
            }
            let (unused, removes, sizes) = std::thread::scope(|s| {
                let removals = s.spawn(|| flatpak_removals(&provider, &pkgs));
                let sizes =
                    gather_profile_sizes(runner, flatpak_profile_dir, &pkgs, &|done, all| {
                        phase(Phase::Measuring(done, all))
                    });
                let (unused, removes) = removals.join().unwrap_or_default();
                (unused, removes, sizes)
            });
            let _ = flatpak_tx.send(LaneResult::Flatpak(FlatpakLane {
                packages: pkgs,
                updates: ups,
                sizes,
                unused,
                removes,
            }));
        });

        let offers_tx = tx.clone();
        s.spawn(move || {
            if !lanes.system {
                return;
            }
            let (offers, complete) = match pacman::sync_inventory(runner) {
                Ok(offers) => offers,
                Err(err) => {
                    tracing::error!(error = %err, "pacman -Sl failed; no repo versions");
                    let _ = offers_tx.send(LaneResult::Error(SourceId::pacman(), err.to_string()));
                    (Vec::new(), false)
                }
            };
            // Sent first, so the counts do not wait for the architecture check.
            let _ = offers_tx.send(LaneResult::RepoOffers(offers.clone(), complete));
            let arch = pacman::repo_arch(runner, &offers);
            let _ = offers_tx.send(LaneResult::RepoArch(arch));
        });

        let cargo_tx = tx.clone();
        s.spawn(move || {
            if !lanes.cargo {
                return;
            }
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
                // No record means nothing was `cargo install`ed, not a failure.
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
            let sizes = gather_cache_sizes(runner, lanes.system, helper, home_dir, &config.cleanup);
            let _ = du_tx.send(LaneResult::Sizes(sizes));
        });

        let aur_tx = tx.clone();
        s.spawn(move || {
            if !lanes.aur {
                return;
            }
            // Sent before the slow `-Qua`, so the pacman row does not wait for the network.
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

        // Or the receive below would never end.
        drop(tx);

        for message in rx {
            // The next message from a lane ends its check. A failed one says nothing about how long
            // a good one takes.
            let (id, ok) = match &message {
                LaneResult::Phase(id, Phase::Measuring(..)) => (Some(id.clone()), true),
                LaneResult::System(..) => (Some(SourceId::pacman()), true),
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
                LaneResult::System(pkgs, ups) => parts.system = Some((pkgs, ups)),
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
    // An image brings its own kernel; no package owns it.
    if distro != Distro::Image {
        scan.kernel = read_running_kernel();
    }
    (scan.pacfiles, scan.pacfiles_checked) = find_pacfiles(&config.cleanup.config_dirs);
    scan.news = news;
    scan.mirror = mirror;
    scan.npm_prefix = npm_prefix;
    if lanes.system
        && let Some(offers) = &parts.offers
    {
        scan.repo_arch = parts.repo_arch.clone();
        if parts.offers_complete {
            // `repo_version` records only different versions, but an equal one must block a hold
            // too: paru forwards it to pacman.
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
        lanes.system,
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

    // Needs the assembled package list, so it runs after the lanes.
    let candidates = crate::analyzer::detect_overlaps(
        &scan,
        &config.overlap.ignore,
        &config.overlap.extra_mappings,
    );
    let paths = crate::analyzer::migrate::probe_paths(&candidates, &config.overlap.extra_mappings);
    scan.profile_dir_sizes = measure_profile_dirs(runner, home_dir, &paths);
    scan
}

/// The mirror is asked only when the master answered, so a dead network costs one timeout.
/// What flatpak calls unused, and what its next update removes. One unanswered installation leaves
/// the second unknown.
fn flatpak_removals(
    provider: &FlatpakProvider,
    packages: &[Package],
) -> (Vec<RuntimeRef>, Option<Vec<RuntimeRef>>) {
    let places: std::collections::BTreeSet<&str> = packages
        .iter()
        .filter_map(|p| p.installation.as_deref())
        .collect();
    std::thread::scope(|s| {
        let lanes: Vec<_> = places
            .into_iter()
            .map(|at| {
                (
                    s.spawn(move || provider.unused(at)),
                    s.spawn(move || provider.update_removes(at)),
                )
            })
            .collect();
        let (mut unused, mut removes) = (Vec::new(), Some(Vec::new()));
        for (u, r) in lanes {
            unused.extend(u.join().unwrap_or_default());
            removes = removes.zip(r.join().ok().flatten()).map(|(mut all, more)| {
                all.extend(more);
                all
            });
        }
        (unused, removes)
    })
}

pub(super) fn network(
    runner: &dyn CommandRunner,
    config: &Config,
    pacman: bool,
    distro: Distro,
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
        // Arch's master says nothing about a mirror of other repositories.
        let mirror = (config.scan.mirror_check && pacman && distro != Distro::OwnRepos)
            .then(|| crate::providers::mirror::check(runner, timeout))
            .flatten();
        (news.join().unwrap_or_default(), mirror)
    })
}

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
