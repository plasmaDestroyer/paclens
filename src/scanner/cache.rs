//! Scan cache (design §7): the on-disk `ScanResult` and its invalidation rules.
//!
//! The cache is a TOML-serialized `ScanResult` at `~/.cache/paclens/scan.toml`.
//! The dependency graph and overlaps are *not* stored — they are recomputed on
//! load (design §7). Writes are atomic: write `.tmp`, then `rename`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, anyhow};
use chrono::{DateTime, Utc};
use directories::ProjectDirs;

use crate::config::Config;
use crate::model::{SCHEMA_VERSION, ScanResult};

const CACHE_FILENAME: &str = "scan.toml";

/// The one kind of old scan that is not worth showing.
pub const OTHER_SCHEMA: &str = "schema version changed";

const PACMAN_DB_DIR: &str = "/var/lib/pacman/local/";
const MIRROR_FILES: [&str; 2] = ["/etc/pacman.conf", "/etc/pacman.d/mirrorlist"];

/// `~/.cache/paclens`, created (0700) if absent. Home of the scan cache and
/// the last-run pacman transcript (#81).
pub fn cache_dir() -> anyhow::Result<PathBuf> {
    let dirs = ProjectDirs::from("", "", "paclens")
        .ok_or_else(|| anyhow!("could not determine the cache directory for this platform"))?;
    private_dir(dirs.cache_dir())
}

/// A located scan cache. Construct with [`Cache::locate`].
pub struct Cache {
    path: PathBuf,
}

impl Cache {
    /// Resolve `~/.cache/paclens/scan.toml`, create the directory (0700) if
    /// absent. Readers never touch pending writes. A config of its own asks
    /// for other sources, so it keeps a scan of its own.
    pub fn locate(config: &Config) -> anyhow::Result<Self> {
        Ok(Self {
            path: cache_dir()?.join(filename(config.file.as_deref())),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the cached scan. `Ok(None)` if it is absent or corrupt (a corrupt
    /// cache is logged and treated as a miss, not a hard error).
    pub fn read(&self) -> anyhow::Result<Option<ScanResult>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(&self.path)
            .with_context(|| format!("failed to read cache: {}", self.path.display()))?;
        match toml::from_str::<ScanResult>(&text) {
            Ok(mut scan) => {
                // A cache written before #17 says brew's and fwupd's counts
                // were accurate; `status --check` reads it without a rescan.
                for s in &mut scan.sources {
                    if crate::providers::simple::for_kind(&s.kind)
                        .is_some_and(|r| r.refresh.is_some())
                    {
                        s.accurate_updates = false;
                    }
                }
                Ok(Some(scan))
            }
            Err(err) => {
                tracing::warn!(error = %err, "scan cache is corrupt; ignoring it");
                Ok(None)
            }
        }
    }

    /// Atomically write the scan: serialize, write `.tmp`, then `rename`
    /// (design §10).
    pub fn write(&self, scan: &ScanResult) -> anyhow::Result<()> {
        let text = toml::to_string(scan).context("failed to serialize scan cache")?;
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (tmp, mut file) = loop {
            let tmp = self.path.with_extension(format!(
                "toml.{}.{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::File::create_new(&tmp) {
                Ok(f) => break (tmp, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };
        if let Err(e) = file
            .write_all(text.as_bytes())
            .and_then(|_| fs::rename(&tmp, &self.path))
        {
            let _ = fs::remove_file(tmp);
            return Err(e).context("failed to commit scan cache");
        }
        Ok(())
    }
}

fn filename(other_config: Option<&str>) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let Some(file) = other_config else {
        return CACHE_FILENAME.into();
    };
    let mut hash = DefaultHasher::new();
    file.hash(&mut hash);
    format!("scan-{:016x}.toml", hash.finish())
}

/// Why a cached scan is stale, or `None` if it is still usable. Gathers the
/// filesystem inputs and defers to [`staleness_with`] for the (pure) rules.
/// The `--refresh` flag is handled by the caller, before this is reached.
pub fn staleness(
    scan: &ScanResult,
    cache_path: &Path,
    config: &Config,
    config_path: Option<&Path>,
) -> Option<&'static str> {
    // First: numbers of another shape are never shown, whatever else is old.
    if scan.schema_version != SCHEMA_VERSION {
        return Some(OTHER_SCHEMA);
    }
    // A reboot is what the scan may have asked for.
    if super::boot_time().is_some_and(|boot| boot > scan.scanned_at) {
        return Some("the machine was restarted");
    }
    staleness_with(
        scan,
        config.general.cache_ttl,
        Utc::now(),
        pacman_db_mtime(),
        // ponytail: the two files reflector / rate-mirrors write; a mirror
        // list Included from elsewhere waits for the TTL.
        MIRROR_FILES
            .iter()
            .filter_map(|p| mtime(Path::new(p)))
            .max(),
        config_path.and_then(mtime),
        mtime(cache_path),
    )
}

/// Pure invalidation logic, checked in the order from design §7. Times are
/// passed in so this is deterministic and unit-testable.
fn staleness_with(
    scan: &ScanResult,
    ttl_secs: u64,
    now: DateTime<Utc>,
    pacman_db_mtime: Option<SystemTime>,
    mirrors_mtime: Option<SystemTime>,
    config_mtime: Option<SystemTime>,
    cache_mtime: Option<SystemTime>,
) -> Option<&'static str> {
    if scan.schema_version != SCHEMA_VERSION {
        return Some(OTHER_SCHEMA);
    }
    if let Some(t) = pacman_db_mtime
        && DateTime::<Utc>::from(t) > scan.scanned_at
    {
        return Some("pacman database changed");
    }
    // The mirror check names a server; a new list makes that stale (#6).
    if let Some(t) = mirrors_mtime
        && DateTime::<Utc>::from(t) > scan.scanned_at
    {
        return Some("mirror list changed");
    }
    // `ttl_secs == 0` means "always re-scan" (config docs).
    let age = now.signed_duration_since(scan.scanned_at).num_seconds();
    if ttl_secs == 0 || age < 0 || age as u64 > ttl_secs {
        return Some("cache TTL expired");
    }
    if let (Some(cfg), Some(cache)) = (config_mtime, cache_mtime)
        && cfg > cache
    {
        return Some("config changed");
    }
    None
}

/// Moves with every package installed, upgraded or removed.
pub fn pacman_db_mtime() -> Option<SystemTime> {
    mtime(Path::new(PACMAN_DB_DIR))
}

fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(unix)]
/// Create `dir` (0700) if it is missing, and return it.
fn private_dir(dir: &Path) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("failed to create cache directory: {}", dir.display()))?;
    Ok(dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CacheSizes, Source, SourceId, SourceKind};

    #[test]
    fn private_dir_creates_a_0700_dir_and_accepts_an_existing_one() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = std::env::temp_dir().join(format!("paclens-private-dir-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let dir = tmp.join("new");
        assert_eq!(private_dir(&dir).unwrap(), dir);
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert_eq!(private_dir(&dir).unwrap(), dir);
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_config_of_its_own_keeps_a_scan_of_its_own() {
        assert_eq!(filename(None), CACHE_FILENAME);
        let (a, b) = (filename(Some("/a.toml")), filename(Some("/b.toml")));
        assert!(a != b && a != CACHE_FILENAME, "{a} {b}");
        assert_eq!(a, filename(Some("/a.toml")));
    }

    fn sample_scan(scanned_at: DateTime<Utc>, schema: u32) -> ScanResult {
        ScanResult {
            schema_version: schema,
            scanned_at,
            sources: vec![
                Source {
                    id: SourceId::pacman(),
                    kind: SourceKind::Pacman,
                    available: true,
                    last_scanned: Some(scanned_at),
                    accurate_updates: true,
                    scan_error: None,
                },
                Source {
                    id: SourceId::flatpak(),
                    kind: SourceKind::Flatpak,
                    available: true,
                    last_scanned: Some(scanned_at),
                    accurate_updates: true,
                    scan_error: None,
                },
            ],
            packages: Vec::new(),
            updates: Vec::new(),
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: CacheSizes {
                pacman_cache_bytes: Some(5_986_725_560),
                ..CacheSizes::default()
            },
            flatpak_profile_sizes: Default::default(),
            profile_dir_sizes: Default::default(),
            aur_helper: crate::providers::aur::HelperChoice::Detected(
                crate::providers::aur::AurHelper::Paru,
            ),
            kernel: None,
            pacfiles: Vec::new(),
            stale_processes: Vec::new(),
            repo_arch: Default::default(),
            news: Vec::new(),
            mirror: None,
            overlap_failures: Default::default(),
            build_deps: Default::default(),
            check_ms: Default::default(),
            shadows: Vec::new(),
        }
    }

    #[test]
    fn toml_round_trip_preserves_scan_including_flatpak_scope() {
        let mut scan = sample_scan(Utc::now(), SCHEMA_VERSION);
        scan.sources[0].scan_error = Some("checkupdates exited with code 1".to_string());
        let text = toml::to_string(&scan).expect("serialize");
        let back: ScanResult = toml::from_str(&text).expect("deserialize");
        assert_eq!(scan, back);
    }

    #[test]
    fn fresh_scan_is_not_stale() {
        let now = Utc::now();
        let scan = sample_scan(now, SCHEMA_VERSION);
        assert_eq!(
            staleness_with(&scan, 3600, now, None, None, None, None),
            None
        );
    }

    #[test]
    fn schema_mismatch_is_stale() {
        let now = Utc::now();
        let scan = sample_scan(now, SCHEMA_VERSION + 1);
        assert_eq!(
            staleness_with(&scan, 3600, now, None, None, None, None),
            Some("schema version changed")
        );
    }

    #[test]
    fn old_scan_past_ttl_is_stale() {
        let scanned = Utc::now() - chrono::Duration::hours(2);
        let scan = sample_scan(scanned, SCHEMA_VERSION);
        assert_eq!(
            staleness_with(&scan, 3600, Utc::now(), None, None, None, None),
            Some("cache TTL expired")
        );
    }

    #[test]
    fn zero_ttl_always_stale() {
        let now = Utc::now();
        let scan = sample_scan(now, SCHEMA_VERSION);
        assert_eq!(
            staleness_with(&scan, 0, now, None, None, None, None),
            Some("cache TTL expired")
        );
    }

    #[test]
    fn newer_pacman_db_is_stale() {
        let scanned = Utc::now() - chrono::Duration::minutes(5);
        let scan = sample_scan(scanned, SCHEMA_VERSION);
        let db_touched = SystemTime::from(Utc::now()); // after scanned_at
        assert_eq!(
            staleness_with(&scan, 3600, Utc::now(), Some(db_touched), None, None, None),
            Some("pacman database changed")
        );
    }

    #[test]
    fn a_mirror_list_changed_since_the_scan_is_stale() {
        let scanned = Utc::now() - chrono::Duration::minutes(5);
        let scan = sample_scan(scanned, SCHEMA_VERSION);
        let edited = SystemTime::now();
        assert_eq!(
            staleness_with(&scan, 3600, Utc::now(), None, Some(edited), None, None),
            Some("mirror list changed")
        );
        let before = SystemTime::from(scanned - chrono::Duration::minutes(1));
        assert_eq!(
            staleness_with(&scan, 3600, Utc::now(), None, Some(before), None, None),
            None
        );
    }

    #[test]
    fn newer_config_than_cache_is_stale() {
        let now = Utc::now();
        let scan = sample_scan(now, SCHEMA_VERSION);
        let cache_mtime = SystemTime::from(now - chrono::Duration::minutes(10));
        let config_mtime = SystemTime::from(now);
        assert_eq!(
            staleness_with(
                &scan,
                3600,
                now,
                None,
                None,
                Some(config_mtime),
                Some(cache_mtime)
            ),
            Some("config changed")
        );
    }

    /// A unique scratch cache under the temp dir, plus a cleanup guard.
    fn scratch_cache(tag: &str) -> Cache {
        let dir = std::env::temp_dir().join(format!(
            "paclens-cache-{}-{}-{:?}",
            tag,
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        Cache {
            path: dir.join(CACHE_FILENAME),
        }
    }

    #[test]
    fn write_then_read_round_trips_on_disk() {
        let cache = scratch_cache("roundtrip");
        let scan = sample_scan(Utc::now(), SCHEMA_VERSION);
        cache.write(&scan).expect("write");
        let read = cache.read().expect("read").expect("present");
        assert_eq!(read, scan);
        // The atomic temp file must not linger after a successful write.
        assert_eq!(
            fs::read_dir(cache.path.parent().unwrap()).unwrap().count(),
            1
        );
        let _ = fs::remove_dir_all(cache.path.parent().unwrap());
    }

    #[test]
    fn read_absent_cache_is_none() {
        let cache = scratch_cache("absent");
        assert!(cache.read().expect("read").is_none());
        let _ = fs::remove_dir_all(cache.path.parent().unwrap());
    }

    #[test]
    fn read_corrupt_cache_is_none_not_error() {
        let cache = scratch_cache("corrupt");
        fs::write(&cache.path, "this is { not valid toml").expect("seed corrupt");
        assert!(cache.read().expect("read returns Ok").is_none());
        let _ = fs::remove_dir_all(cache.path.parent().unwrap());
    }

    /// A cache written before #17 claims brew's count was accurate; reading
    /// it must not carry that claim forward.
    #[test]
    fn an_old_cache_cannot_call_brew_accurate() {
        let cache = scratch_cache("old-brew");
        let mut scan = ScanResult::empty();
        scan.sources.push(crate::model::Source {
            id: crate::model::SourceId::brew(),
            kind: crate::model::SourceKind::Brew,
            available: true,
            last_scanned: Some(chrono::Utc::now()),
            accurate_updates: true,
            scan_error: None,
        });
        cache.write(&scan).expect("write");
        let back = cache.read().expect("read").expect("some");
        assert!(!back.sources[0].accurate_updates);
        assert!(back.sources[0].counts_floor());
    }
    #[test]
    fn concurrent_writers_publish_whole_scans() {
        let c = scratch_cache("concurrent");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    c.write(&sample_scan(Utc::now(), SCHEMA_VERSION)).unwrap();
                    assert!(c.read().unwrap().is_some());
                });
            }
        });
        fs::remove_dir_all(c.path.parent().unwrap()).unwrap();
    }

    #[test]
    fn another_schema_is_said_before_any_other_reason() {
        let scan = sample_scan(DateTime::<Utc>::UNIX_EPOCH, SCHEMA_VERSION - 1);
        let why = staleness(&scan, Path::new("/none"), &Config::default(), None);
        assert_eq!(why, Some(OTHER_SCHEMA), "older than the boot, too");
    }
}
