use super::*;

pub(super) struct ComposeInput<'a> {
    pub(super) now: DateTime<Utc>,
    pub(super) config: &'a Config,
    pub(super) distro: Distro,
    pub(super) lanes: Lanes,
    pub(super) system_available: bool,
    pub(super) flatpak_available: bool,
    pub(super) checkupdates_available: bool,
    pub(super) cargo_available: bool,
    pub(super) simple_available: u32,
    pub(super) aur_helper: &'a aur::HelperChoice,
}

/// Builds the partials and the finished scan. `last_scanned` is set only once a source's own data
/// has settled; the dashboard reads it to decide whether a count is real.
pub(super) fn compose(parts: &Parts, input: &ComposeInput) -> ScanResult {
    let ComposeInput {
        now,
        config,
        distro,
        lanes,
        system_available,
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
            available: system_available,
            last_scanned: (lanes.system && parts.system_done(lanes)).then_some(now),
            accurate_updates: checkupdates_available,
            scan_error: parts.errors.get(&SourceId::pacman()).cloned(),
        });
    }
    if config.sources.aur {
        // Foreign packages list through pacman either way; without a helper only the updates are
        // missing.
        sources.push(Source {
            id: SourceId::aur(),
            kind: SourceKind::Aur,
            available: aur_helper.helper().is_some() && system_available,
            last_scanned: (lanes.aur && parts.aur_done(lanes)).then_some(now),
            accurate_updates: true,
            scan_error: parts.errors.get(&SourceId::aur()).cloned(),
        });
    }
    if config.sources.flatpak {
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
        // Crates still list without `cargo-update`, but nothing can say whether they are current.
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
            // A cached index makes the count a floor.
            accurate_updates: simple.refresh.is_none(),
            scan_error: parts.errors.get(&id).cloned(),
            id,
        });
    }

    let mut packages = Vec::new();
    let mut updates = Vec::new();

    // Before `-Qm` is in, foreign packages would count under pacman and then move to the aur.
    if parts.system_done(lanes) {
        if let Some((pkgs, ups)) = &parts.system {
            packages.extend(pkgs.iter().cloned());
            updates.extend(ups.iter().cloned());
        }
        if let Some(offers) = &parts.offers {
            // The first repo that carries a package wins, in pacman.conf order, which `-Sl` keeps.
            // Taking the highest version would invent updates.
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
        // A repo dropped from pacman.conf leaves packages foreign too; only those built here are
        // the aur's.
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
    let (mut flatpak_unused, mut flatpak_removes) = Default::default();
    if let Some(lane) = &parts.flatpak {
        let keep_scope = |scope: Option<FlatpakScope>| match scope {
            Some(FlatpakScope::User) => config.scan.flatpak_include_user,
            Some(FlatpakScope::System) => config.scan.flatpak_include_system,
            // Unknown scope: better shown than hidden.
            None => true,
        };
        let kept: Vec<Package> = lane
            .packages
            .iter()
            .filter(|p| keep_scope(p.scope))
            .cloned()
            .collect();
        let mut flatpak_updates = lane.updates.clone();
        packages.extend(kept);
        reconcile_flatpak_updates(&mut flatpak_updates, &packages);
        flatpak_updates.retain(|u| {
            packages
                .iter()
                .any(|p| p.name == u.package_name && p.source_id == u.source_id)
        });
        updates.append(&mut flatpak_updates);
        flatpak_profile_sizes = lane.sizes.clone();
        flatpak_unused = lane.unused.clone();
        flatpak_removes = lane.removes.clone();
    }

    ScanResult {
        schema_version: SCHEMA_VERSION,
        scanned_at: now,
        sources,
        packages,
        updates,
        distro,
        cached_archives: None,
        pacman_estimate: None,
        npm_prefix: None,
        aur_only: Default::default(),
        services_checked: false,
        pacfiles_checked: false,
        cache_sizes: parts.sizes.clone().unwrap_or_default(),
        flatpak_unused,
        flatpak_removes,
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

/// `remote-ls` reports only what is available, so the current version comes from the installed
/// list.
pub(super) fn reconcile_flatpak_updates(updates: &mut [PendingUpdate], installed: &[Package]) {
    for update in updates.iter_mut() {
        // Until here `net` holds the new size, not the difference.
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
