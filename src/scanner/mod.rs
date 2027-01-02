pub mod cache;
mod compose;
mod host;
mod lanes;
mod lock;
mod shadows;
mod sizes;

use compose::*;
pub use host::*;
use lanes::*;
pub use lock::*;
use shadows::*;
use sizes::*;

use crate::config::Config;
use crate::model::PACMAN_CACHE_DIR;
use crate::model::{
    CacheSizes, Distro, FlatpakScope, Package, PendingUpdate, RuntimeRef, SCHEMA_VERSION,
    ScanResult, Source, SourceId, SourceKind,
};
use crate::providers::aur;
use crate::providers::flatpak::FlatpakProvider;
use crate::providers::pacman::{self, PacmanProvider};
use crate::providers::simple::{SIMPLE, SimpleSource};
use crate::providers::{CommandRunner, binary_on_path};
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};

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

/// Never runs a subprocess.
pub fn load_cached(
    config: &Config,
    config_path: Option<&Path>,
) -> anyhow::Result<Option<ScanResult>> {
    Ok(load_shown(config, config_path)?
        .filter(|(_, stale)| !stale)
        .map(|(scan, _)| scan))
}

/// The last scan and whether it is stale. Nothing from another schema.
pub fn load_shown(
    config: &Config,
    config_path: Option<&Path>,
) -> anyhow::Result<Option<(ScanResult, bool)>> {
    let cache = cache::Cache::locate(config)?;
    let Some(mut scan) = cache.read()? else {
        return Ok(None);
    };
    let stale = cache::staleness(&scan, cache.path(), config, config_path);
    match stale {
        None => tracing::info!("using cached scan"),
        Some(reason) => tracing::info!(reason, "cache stale; re-scanning"),
    }
    // Another distro has other commands; an older version of paclens did not know any.
    if stale == Some(cache::OTHER_SCHEMA) || scan.distro != distro() {
        return Ok(None);
    }
    crate::analyzer::shadows::resolve(&mut scan.shadows, &reader_path(), executable_in);
    Ok(Some((scan, stale.is_some())))
}

/// A failed cache write is logged; the scan is still returned.
pub fn scan_and_store(runner: &dyn CommandRunner, config: &Config) -> anyhow::Result<ScanResult> {
    scan_and_store_inner(runner, config, None)
}

pub enum Progress {
    /// Every source carrying `last_scanned` is final.
    Partial(Box<ScanResult>),
    Phase(SourceId, Phase),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Packages read so far.
    Reading(usize),
    Checking,
    /// App data directories measured, out of how many.
    Measuring(usize, usize),
}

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
    let cache = cache::Cache::locate(config)?;
    let mut scan = scan_inner(runner, config, progress);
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

/// No package lists, no update checks, no network.
pub fn detect_sources(runner: &dyn CommandRunner, config: &Config) -> ScanResult {
    let distro = distro();
    let system_available = distro != Distro::Image && PacmanProvider::new(runner).is_available();
    let flatpak_available = FlatpakProvider::new(runner).is_available();
    let now = Utc::now();
    let aur_helper = aur::detect(&config.general.aur_helper);
    let lanes = Lanes {
        system: config.sources.pacman && system_available,
        flatpak: config.sources.flatpak && flatpak_available,
        aur: config.sources.aur && config.sources.pacman && system_available,
        cargo: config.sources.cargo
            && crate::providers::binary_on_path(crate::providers::cargo::CARGO_BIN),
        simple: simple_mask(|s| {
            (s.enabled)(config)
                && s.on_path()
                && (s.kind != SourceKind::GoBin || crate::providers::gobin::present(runner))
        }),
    };
    compose(
        &Parts::default(),
        &ComposeInput {
            now,
            config,
            distro,
            lanes,
            system_available,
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

fn scan_inner(
    runner: &dyn CommandRunner,
    config: &Config,
    progress: Option<&dyn Fn(Progress)>,
) -> ScanResult {
    let distro = distro();
    let system_available = distro != Distro::Image && PacmanProvider::new(runner).is_available();
    let flatpak_available = FlatpakProvider::new(runner).is_available();
    let checkupdates = crate::providers::binary_on_path(pacman::CHECKUPDATES_BIN);
    // Without cargo nothing could update or remove what its record lists.
    let cargo_available = crate::providers::binary_on_path(crate::providers::cargo::CARGO_BIN);
    let simple_available = simple_mask(SimpleSource::on_path);
    let helper = aur::detect(&config.general.aur_helper);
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
    let home_dir = crate::dirs::home();
    assemble(
        runner,
        config,
        Availability {
            distro,
            system: system_available,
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

#[cfg(test)]
mod tests;
