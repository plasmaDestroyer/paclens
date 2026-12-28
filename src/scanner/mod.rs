//! Scan orchestration and the scan cache.
//!
//! Detects available providers, runs them concurrently on scoped threads
//! (one lane each for pacman, the AUR, flatpak, cargo and `du`), assembles a
//! `ScanResult`, and persists it to the cache ([`cache`]). Never analyzes
//! data (design §6).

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
    CacheSizes, FlatpakScope, Package, PendingUpdate, SCHEMA_VERSION, ScanResult, Source, SourceId,
    SourceKind,
};
use crate::providers::aur;
use crate::providers::flatpak::FlatpakProvider;
use crate::providers::pacman::{self, PacmanProvider};
use crate::providers::simple::{SIMPLE, SimpleSource};
use crate::providers::{CommandRunner, binary_on_path};
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};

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

/// The instant half: a fresh cache hit or `None`. Never runs a subprocess.
pub fn load_cached(
    config: &Config,
    config_path: Option<&Path>,
) -> anyhow::Result<Option<ScanResult>> {
    Ok(load_shown(config, config_path)?
        .filter(|(_, stale)| !stale)
        .map(|(scan, _)| scan))
}

/// The last scan and whether it is stale, for a screen that shows old numbers
/// while a new scan runs. Nothing from another schema.
pub fn load_shown(
    config: &Config,
    config_path: Option<&Path>,
) -> anyhow::Result<Option<(ScanResult, bool)>> {
    let cache = cache::Cache::locate()?;
    let Some(mut scan) = cache.read()? else {
        return Ok(None);
    };
    let stale = cache::staleness(&scan, cache.path(), config, config_path);
    match stale {
        None => tracing::info!("using cached scan"),
        Some(reason) => tracing::info!(reason, "cache stale; re-scanning"),
    }
    if stale == Some(cache::OTHER_SCHEMA) {
        return Ok(None);
    }
    crate::analyzer::shadows::resolve(&mut scan.shadows, &reader_path(), executable_in);
    Ok(Some((scan, stale.is_some())))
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

#[cfg(test)]
mod tests;
