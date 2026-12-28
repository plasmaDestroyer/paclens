use super::*;

/// The unchanging half of what `compose` needs.
pub(super) struct ComposeInput<'a> {
    pub(super) now: DateTime<Utc>,
    pub(super) config: &'a Config,
    pub(super) lanes: Lanes,
    pub(super) pacman_available: bool,
    pub(super) flatpak_available: bool,
    pub(super) checkupdates_available: bool,
    pub(super) cargo_available: bool,
    pub(super) simple_available: u32,
    pub(super) aur_helper: &'a aur::HelperChoice,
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
pub(super) fn compose(parts: &Parts, input: &ComposeInput) -> ScanResult {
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

/// Fill in the current version for flatpak updates by matching app ids
/// against the installed list — `remote-ls` reports only what is available.
///
/// It used to fix up the source id too, when a scoped id had to be guessed
/// back from the installed package. There is one flatpak id now, so the
/// provider already sets it; the scope lives on the installed package and the
/// planner reads it there.
pub(super) fn reconcile_flatpak_updates(updates: &mut [PendingUpdate], installed: &[Package]) {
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
