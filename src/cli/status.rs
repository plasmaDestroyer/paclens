//! `paclens status` — print a dashboard summary to stdout.
//!
//! Loads from the scan cache when fresh (else re-scans), then prints a headline
//! (total pending updates) and an aligned per-source table: installed/update
//! counts and availability, followed by the cache size and last-scan time. The
//! `--check` prints just the cached count, for status bars.
//!
//! The per-source counts and the byte/time formatting are shared with the TUI
//! dashboard (`crate::model::summarize`, `crate::format`) so the two never
//! disagree (principle P5). Coloring goes through the shared `Styles`.

use std::path::Path;

use super::output::{self, OutputFormat};

use crate::analyzer::dblock::DbLock;
use crate::cli::filter::SourceFilter;
use crate::cli::style::Styles;
use crate::config::Config;
use crate::format::{human_bytes, relative_time};
use crate::model::{ScanResult, SourceSummary, summarize};
use crate::providers::SystemCommandRunner;
use crate::scanner;

use crate::config::schema::Notifications;

fn notification(scan: &ScanResult, mode: Notifications) -> Option<String> {
    let total = scan.updates.len();
    if mode == Notifications::Never || (mode == Notifications::OnUpdates && total == 0) {
        return None;
    }
    let (_, code) = check_line(Some(scan));
    let suffix = if code == 2 || scan.sources.iter().any(|s| s.counts_floor()) {
        " (incomplete or cached checks)"
    } else {
        ""
    };
    Some(format!("Updates found: {total}{suffix}"))
}

/// One timer tick. `update` also installs what needs no password and asks
/// nothing, from the sources it allows (#88).
pub fn background(config: &Config, update: Option<&SourceFilter>) -> anyhow::Result<()> {
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let mut scan = scanner::scan_and_store(&runner, config)?;
    let mut report = None;
    if let Some(filter) = update {
        let known: Vec<&str> = scan.sources.iter().map(|s| s.id.as_str()).collect();
        filter.check(&known)?;
        report = super::update::unattended(config, &scan, filter)?;
        if report.is_some() {
            scan = scanner::scan_and_store(&runner, config)?;
        }
    }
    let body = match (&report, config.general.notifications) {
        (_, Notifications::Never) => None,
        (Some(report), mode) => Some(updated_line(report, notification(&scan, mode))),
        (None, mode) => notification(&scan, mode),
    };
    if let Some(body) = body {
        let result = std::process::Command::new("notify-send")
            .args(["paclens", &body])
            .status()?;
        anyhow::ensure!(result.success(), "notify-send failed: {result}");
    }
    match report {
        Some(report) => super::update::outcome(&report, &config.update),
        None => Ok(()),
    }
}

/// What an unattended update did, then what is still waiting.
fn updated_line(report: &crate::executor::ExecutionReport, waiting: Option<String>) -> String {
    use crate::executor::StepStatus;
    let labels = |want: fn(&StepStatus) -> bool| {
        let named = report.steps.iter().filter(|s| want(&s.status));
        named
            .map(|s| s.label.clone())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let done = labels(|s| *s == StepStatus::Succeeded);
    let failed = labels(|s| matches!(s, StepStatus::Failed { .. }));
    let mut lines = Vec::new();
    if !done.is_empty() {
        lines.push(format!("Updated: {done}"));
    }
    if !failed.is_empty() {
        lines.push(format!("Failed: {failed}"));
    }
    lines.extend(waiting);
    lines.join("\n")
}

pub fn run(
    config: &Config,
    refresh: bool,
    config_path: Option<&Path>,
    filter: &SourceFilter,
    format: OutputFormat,
    styles: &Styles,
) -> anyhow::Result<()> {
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let mut scan = scanner::load_or_scan(&runner, config, refresh, config_path)?;
    filter.narrow(&mut scan)?;
    let since = crate::cli::history::read_tail(
        Path::new(crate::cli::history::PACMAN_LOG),
        crate::cli::history::TAIL_BYTES,
    )
    .ok()
    .and_then(|log| crate::analyzer::news::last_upgrade(&crate::analyzer::history::parse(&log)));
    // Live, not from the scan: a lock outlives no cache (#5).
    let lock = scanner::probe_db_lock();
    let tool = crate::executor::sudo::detect(config);
    if format == OutputFormat::Json {
        print!("{}", render_json(&scan, since, &lock)?);
        return Ok(());
    }
    print!(
        "{}",
        render_status_since(&scan, since, &lock, tool, styles, !filter.only.is_empty())
    );
    Ok(())
}

/// Counts use the same summary as the text table; unchecked is not zero.
fn render_json(
    scan: &ScanResult,
    since: Option<chrono::DateTime<chrono::FixedOffset>>,
    lock: &DbLock,
) -> anyhow::Result<String> {
    #[derive(serde::Serialize)]
    struct SourceJson<'a> {
        #[serde(flatten)]
        source: &'a crate::model::Source,
        installed: Option<usize>,
        updates: Option<usize>,
        count_is_floor: bool,
        note: Option<String>,
    }
    #[derive(serde::Serialize)]
    struct StatusJson<'a> {
        scanned_at: chrono::DateTime<chrono::Utc>,
        sources: Vec<SourceJson<'a>>,
        updates: &'a [crate::model::PendingUpdate],
        pacman_estimate: Option<&'a crate::model::UpgradeEstimate>,
        cache_sizes: &'a crate::model::CacheSizes,
        db_lock: &'a DbLock,
        reboot: crate::analyzer::kernel::RebootStatus,
        news: Vec<crate::analyzer::news::Relevant<'a>>,
        mirror: crate::analyzer::mirror::Verdict,
        #[serde(serialize_with = "serialize_repo_arch_mismatches")]
        repo_arch_mismatches: Vec<(String, String)>,
        outranked: Vec<crate::analyzer::outranked::Outranked>,
        shadows: &'a [crate::analyzer::shadows::Shadow],
    }
    let sources = scan
        .sources
        .iter()
        .map(|source| {
            let summary = summarize(scan, |id| id == &source.id);
            let row = Counts::new(source, &summary);
            SourceJson {
                source,
                installed: row.installed,
                updates: row.updates,
                count_is_floor: row.floor,
                note: scan.source_note(&source.id),
            }
        })
        .collect();
    output::json(
        "status",
        &StatusJson {
            scanned_at: scan.scanned_at,
            sources,
            updates: &scan.updates,
            pacman_estimate: scan.pacman_estimate.as_ref(),
            cache_sizes: &scan.cache_sizes,
            db_lock: lock,
            reboot: crate::analyzer::reboot_status(scan.kernel.as_ref(), &scan.packages),
            news: crate::analyzer::news::relevant(scan, since),
            mirror: crate::analyzer::mirror::verdict(scan.mirror.as_ref()),
            repo_arch_mismatches: crate::analyzer::outranked::arch_mismatch(scan),
            outranked: crate::analyzer::outranked::outranked(scan),
            shadows: &scan.shadows,
        },
    )
}

fn serialize_repo_arch_mismatches<S: serde::Serializer>(
    mismatches: &[(String, String)],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(serde::Serialize)]
    struct Mismatch<'a> {
        repo: &'a str,
        arch: &'a str,
    }
    serializer.collect_seq(
        mismatches
            .iter()
            .map(|(repo, arch)| Mismatch { repo, arch }),
    )
}

struct Counts {
    installed: Option<usize>,
    updates: Option<usize>,
    floor: bool,
    failed: bool,
}
impl Counts {
    fn new(source: &crate::model::Source, summary: &SourceSummary) -> Self {
        let failed = source.scan_error.is_some();
        let known = !failed && source.last_scanned.is_some();
        Self {
            installed: known.then_some(summary.installed),
            updates: update_count(summary, !known),
            floor: known && source.counts_floor(),
            failed,
        }
    }
}
fn update_count(summary: &SourceSummary, failed: bool) -> Option<usize> {
    (summary.available && !failed).then_some(summary.updates)
}

/// `status --check`, for status bars: the pending count on one line, from
/// the cache only — never a scan, so a bar can call it every few seconds.
/// Exit 0 when up to date, 1 when updates are pending, 2 when the answer is
/// unknown (no cache, a source whose check failed or never ran, or one read
/// against a cached index — #17), or an `--only`/`--disable` id the cache
/// does not know (#30).
pub fn check(config: &Config, filter: &SourceFilter) -> std::process::ExitCode {
    let mut scan = scanner::cache::Cache::locate(config)
        .and_then(|c| c.read())
        .ok()
        .flatten()
        .filter(|s| s.schema_version == crate::model::SCHEMA_VERSION);
    // No cache, nothing to check the ids against: the answer is `?` anyway.
    if let Some(scan) = scan.as_mut()
        && let Err(err) = filter.narrow(scan)
    {
        eprintln!("error: {err:#}");
        return std::process::ExitCode::from(2);
    }
    let (line, code) = check_line(scan.as_ref());
    println!("{line}");
    std::process::ExitCode::from(code)
}

/// The pure half of [`check`].
fn check_line(scan: Option<&ScanResult>) -> (String, u8) {
    let Some(scan) = scan else {
        return ("?".to_string(), 2);
    };
    let total = scan.updates.len();
    // A count with an unchecked source in it is a floor, not an answer.
    if scan.sources.iter().any(|s| {
        // Listed but uncheckable counts only when something is installed:
        // an empty inventory has nothing whose state is unknown.
        let uncheckable = s.updates_unknown()
            && (s.scan_error.is_some() || scan.packages.iter().any(|p| p.source_id == s.id));
        uncheckable || s.unchecked()
    }) {
        return (format!("{total}+"), 2);
    }
    // A cached index is a floor too, but what it found is pending (#17).
    if scan.sources.iter().any(|s| s.counts_floor()) {
        return (format!("{total}+"), if total > 0 { 1 } else { 2 });
    }
    (total.to_string(), u8::from(total > 0))
}

/// Build the whole status block. Pure (no IO) so the no-color rendering is
/// deterministic and unit-testable.
#[cfg(test)]
fn render_status(scan: &ScanResult, s: &Styles) -> String {
    render_status_since(scan, None, &DbLock::Free, None, s, false)
}

/// [`render_status`], with news filtered to posts newer than `since` — the
/// last upgrade, read from pacman's log by the caller.
fn render_status_since(
    scan: &ScanResult,
    since: Option<chrono::DateTime<chrono::FixedOffset>>,
    lock: &DbLock,
    tool: Option<&str>,
    s: &Styles,
    explicit: bool,
) -> String {
    let sources: Vec<_> = if explicit {
        scan.sources.iter().collect()
    } else {
        scan.visible_sources().collect()
    };
    if sources.is_empty() {
        return "No package sources to show.\n".into();
    }
    let total = scan.updates.len();
    let failed = sources.iter().filter(|s| s.scan_error.is_some()).count();
    let unchecked: Vec<_> = sources
        .iter()
        .filter(|s| s.updates_unknown() && s.scan_error.is_none())
        .map(|s| s.id.as_str())
        .collect();
    let cached: Vec<_> = sources
        .iter()
        .filter(|s| s.counts_floor())
        .map(|s| s.id.as_str())
        .collect();
    let summary = if failed > 0 {
        s.summary_updates(&format!(
            "{} found · {} failed",
            crate::format::count(total, "update"),
            crate::format::count(failed, "scan")
        ))
    } else if !unchecked.is_empty() {
        s.summary_updates(&format!(
            "{} found · {} unchecked",
            crate::format::count(total, "update"),
            unchecked.join(", ")
        ))
    } else if !cached.is_empty() {
        // Not "up to date": nobody refreshed that index (#17).
        let found = if total == 0 {
            "no updates found".to_string()
        } else {
            format!(
                "{total}+ {} found",
                if total == 1 { "update" } else { "updates" }
            )
        };
        s.summary_updates(&format!(
            "{found} · {} from a cached index",
            cached.join(", ")
        ))
    } else if total == 0 {
        s.summary_ok("up to date")
    } else {
        s.summary_updates(&format!(
            "{} available",
            crate::format::count(total, "update")
        ))
    };

    let mut out = String::new();
    out.push_str(&format!("{}\n", summary));

    out.push_str(&s.dim(&format!(
        "  {:<8} {:>9}  {:>7}  {}",
        "SOURCE", "INSTALLED", "UPDATES", "STATUS"
    )));
    out.push('\n');

    // One row per source the scan found, in the order the scan lists them.
    // Naming the sources here instead is how `cargo` came to be scanned,
    // cached, and then invisible: a renderer that enumerates what it knows
    // about cannot show a source added later (#11).
    for source in &sources {
        let id = source.id.clone();
        let summary = summarize(scan, |candidate| candidate == &id);
        // Why a source cannot be updated, when that is more specific than
        // "not found" — one answer, shared with the dashboard (P5).
        let reason = scan.unavailable_reason(&source.id);
        // Flag the row itself whenever there is a note, working or not — a
        // stale pin leaves the aur source fine, and the note alone is easy to
        // read past.
        let warned = scan.source_warning(&source.id);
        out.push_str(&render_row_because(
            source.id.as_str(),
            &summary,
            reason,
            warned,
            Counts::new(source, &summary),
            s,
        ));
        out.push('\n');
    }

    out.push('\n');
    // Why a source is degraded, and what fixes it. Shared with the TUI
    // dashboard so the two can never word it differently (P5).
    for source in &sources {
        if let Some(note) = scan.source_note(&source.id) {
            out.push_str(&s.dim(&format!("  {note}")));
            out.push('\n');
        }
    }
    // Packages no configured repo can reach: they never update again, and
    // nothing else on this screen would say so (#78).
    if let Some(line) = crate::analyzer::shadows::summary(&scan.shadows) {
        out.push_str(&s.dim(&format!("  {line}\n")));
    }
    for r in crate::analyzer::news::relevant(scan, since) {
        out.push_str(&s.summary_updates(&format!("  news: {}", r.item.title)));
        out.push_str(&s.dim(&format!(" {}\n", r.item.link)));
    }
    // Same verdict the dashboard row reads (#6).
    let mirror = crate::analyzer::mirror::verdict(scan.mirror.as_ref());
    if let Some(note) = mirror.note() {
        let line = format!("  {note}");
        out.push_str(&match mirror.hint() {
            Some(_) => s.summary_updates(&line),
            None => s.dim(&line),
        });
        out.push('\n');
    }
    if let Some(hint) = mirror.hint() {
        out.push_str(&s.dim(&format!("    {hint}\n")));
    }
    if let Some(note) = crate::analyzer::outranked::arch_summary(scan) {
        out.push_str(&s.error(&format!("  {note}")));
        out.push('\n');
    }
    if let Some(note) =
        crate::analyzer::outranked::summary(&crate::analyzer::outranked::outranked(scan))
    {
        out.push_str(&s.summary_updates(&format!("  {note}")));
        out.push('\n');
    }
    // An update would stop on it, so it reads as an error (#5).
    if let Some(why) = lock.explain(tool) {
        out.push_str(&s.error(&format!("  {why}")));
        out.push('\n');
    }
    // Same sentence the dashboard prints, from the same analyzer (#3).
    let reboot = crate::analyzer::reboot_status(scan.kernel.as_ref(), &scan.packages);
    if let Some(note) = reboot.note() {
        let line = format!("  reboot {note}");
        out.push_str(&if reboot.is_due() {
            s.summary_updates(&line)
        } else {
            s.dim(&line)
        });
        out.push('\n');
    }
    if let Some(line) = scan.estimate_line(&crate::planner::plan_full_upgrade(scan, |_| true)) {
        out.push_str(&format!("  {line}\n"));
    }
    let mut meta = Vec::new();
    if let Some(bytes) = scan.cache_sizes.pacman_cache_bytes {
        meta.push(format!("cache {}", human_bytes(bytes)));
    }
    meta.push(format!("last scan {}", relative_time(scan.scanned_at)));
    let sep = format!(" {} ", s.bullet());
    out.push_str(&s.dim(&format!("  {}", meta.join(sep.as_str()))));
    out.push('\n');
    out
}

/// One source's table row, right-aligning the numeric columns. The numbers are
/// padded to the column width *before* styling so ANSI codes never break the
/// alignment.
#[cfg(test)]
fn render_row(name: &str, summary: &SourceSummary, s: &Styles) -> String {
    render_row_because(
        name,
        summary,
        None,
        false,
        Counts {
            installed: Some(summary.installed),
            updates: update_count(summary, false),
            floor: false,
            failed: false,
        },
        s,
    )
}

/// [`render_row`], with an optional reason replacing the generic "not found"
/// and a `warned` flag that marks the row even when the source still works.
fn render_row_because(
    name: &str,
    summary: &SourceSummary,
    reason: Option<&str>,
    warned: bool,
    row: Counts,
    s: &Styles,
) -> String {
    let installed = if row.installed.is_none() {
        s.dim(&format!("{:>9}", "—"))
    } else {
        format!("{:>9}", summary.installed)
    };
    // A source with no update path checked nothing, so it has no count to
    // show — "0" there would read as "none pending" (design §3).
    // A count read against a cached index is a floor, and says so (#17).
    let updates = if let Some(count) = row.updates {
        // Digits keep their column; the marker gets its own (#17).
        let plus = if row.floor { "+" } else { " " };
        s.updates_count(&format!("{count:>6}{plus}"), count)
    } else {
        s.dim(&format!("{:>6} ", "—"))
    };
    let status = if row.installed.is_none() && summary.available && !row.failed {
        s.warned("unchecked")
    } else if row.failed {
        s.warned("scan failed")
    } else {
        match (summary.available, warned, reason) {
            (true, false, _) => s.available(),
            (true, true, _) => s.warned("ok"),
            (false, true, reason) => s.warned(reason.unwrap_or("not found")),
            // An explained limitation — the source lists fine, it just cannot
            // check for updates. The cell names what is missing; the note
            // below says what restores it.
            (false, false, Some(reason)) => s.unavailable_because(reason),
            (false, false, None) => s.unavailable(),
        }
    };
    format!("  {name:<8} {installed}  {updates}  {status}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ColorTheme;
    use crate::model::SourceId;
    use crate::model::{
        CacheSizes, InstallReason, Package, PendingUpdate, SCHEMA_VERSION, Source, SourceKind,
    };
    use chrono::Utc;

    /// Piped styler: Unicode glyphs, no ANSI — deterministic and the prettiest
    /// plain form (what `paclens status | cat` produces).
    fn plain_styles() -> Styles {
        Styles::resolve(false, ColorTheme::Dark, false)
    }

    /// Forced-plain styler: ASCII glyphs, no ANSI (`--no-color`).
    fn ascii_styles() -> Styles {
        Styles::resolve(true, ColorTheme::Dark, true)
    }

    fn pkg(name: &str, source: SourceId) -> Package {
        Package {
            installation: None,
            flatpak_ref: None,
            repo_version: None,
            scope: None,
            name: name.to_string(),
            version: "1".to_string(),
            source_id: source,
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

    fn upd(name: &str, source: SourceId) -> PendingUpdate {
        PendingUpdate {
            package_name: name.to_string(),
            current_version: "1".to_string(),
            available_version: "2".to_string(),
            source_id: source,
            size: Default::default(),
        }
    }

    fn scan_with(
        packages: Vec<Package>,
        updates: Vec<PendingUpdate>,
        flatpak_ok: bool,
    ) -> ScanResult {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: vec![
                Source {
                    id: SourceId::pacman(),
                    kind: SourceKind::Pacman,
                    available: true,
                    last_scanned: Some(Utc::now()),
                    accurate_updates: true,
                    scan_error: None,
                },
                Source {
                    id: SourceId::flatpak(),
                    kind: SourceKind::Flatpak,
                    available: flatpak_ok,
                    last_scanned: Some(Utc::now()),
                    accurate_updates: true,
                    scan_error: None,
                },
            ],
            packages,
            updates,
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: CacheSizes::default(),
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
    fn absent_tools_stay_in_json_and_an_explicit_status_request() {
        let mut scan = scan_with(vec![], vec![], false);
        scan.sources[1].id = SourceId::pipx();
        scan.sources[1].kind = SourceKind::Pipx;
        scan.sources[1].last_scanned = None;
        assert_eq!(
            render_status(&scan, &ascii_styles()),
            "No package sources to show.\n"
        );
        assert!(
            render_json(&scan, None, &DbLock::Free)
                .unwrap()
                .contains("pipx")
        );
        let filter = SourceFilter {
            only: vec!["pipx".into()],
            disable: vec![],
        };
        filter.narrow(&mut scan).unwrap();
        let text = render_status_since(&scan, None, &DbLock::Free, None, &ascii_styles(), true);
        assert!(
            text.contains("pipx") && text.contains("not found"),
            "{text}"
        );
    }

    #[test]
    fn report_only_npm_stays_when_installed_and_takes_its_note_when_empty() {
        let mut scan = scan_with(vec![pkg("a", SourceId::pacman())], vec![], true);
        scan.sources[1].id = SourceId::npm();
        scan.sources[1].kind = SourceKind::Npm;
        assert!(!render_status(&scan, &ascii_styles()).contains("npm"));
        scan.packages.push(pkg("tool", SourceId::npm()));
        let text = render_status(&scan, &ascii_styles());
        assert!(
            text.contains("npm: report-only")
                && text.lines().any(|l| l.trim_start().starts_with("npm ")),
            "{text}"
        );
    }

    #[test]
    fn json_stale_lock_keeps_its_inferred_confidence() {
        let scan = scan_with(Vec::new(), Vec::new(), true);
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, None, &DbLock::Stale).unwrap()).unwrap();
        assert_eq!(json["db_lock"]["state"], "stale");
        assert_eq!(json["db_lock"]["confidence"], "inferred");
    }

    #[test]
    fn json_repo_arch_mismatches_use_named_fields() {
        let mut scan = scan_with(Vec::new(), Vec::new(), true);
        scan.repo_arch.accepted = vec!["x86_64".into()];
        scan.repo_arch.served = vec![
            ("extra-v3".into(), "x86_64_v3".into()),
            ("core".into(), "x86_64".into()),
        ];
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, None, &DbLock::Free).unwrap()).unwrap();
        assert_eq!(
            json["repo_arch_mismatches"],
            serde_json::json!([{"repo": "extra-v3", "arch": "x86_64_v3"}])
        );
    }

    #[test]
    fn json_keeps_unknown_counts_null_and_cached_counts_as_floors() {
        let mut scan = scan_with(
            vec![pkg("foo", SourceId::pacman())],
            vec![upd("foo", SourceId::pacman())],
            false,
        );
        scan.sources[0].last_scanned = Some(Utc::now());
        scan.sources[0].accurate_updates = false;
        scan.sources[1].last_scanned = Some(Utc::now());
        let lock = DbLock::Held {
            pid: 123,
            name: "pacman".into(),
            confidence: crate::model::Confidence::Inferred,
        };
        let text = render_json(&scan, None, &lock).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["schema"], 1);
        assert_eq!(json["command"], "status");
        assert_eq!(json["sources"][0]["id"], "pacman");
        assert_eq!(json["sources"][0]["installed"], 1);
        assert_eq!(json["sources"][0]["updates"], 1);
        assert_eq!(json["sources"][0]["count_is_floor"], true);
        assert_eq!(
            json.pointer("/sources/1/updates"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(json["updates"][0]["package_name"], "foo");
        assert_eq!(json["db_lock"]["confidence"], "inferred");
        scan.sources[0].scan_error = Some("failed".into());
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, None, &DbLock::Free).unwrap()).unwrap();
        assert_eq!(
            json.pointer("/sources/0/installed"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(
            json.pointer("/sources/0/updates"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(json["sources"][0]["count_is_floor"], false);
        scan.sources[0].scan_error = None;
        scan.sources[0].last_scanned = None;
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, None, &DbLock::Free).unwrap()).unwrap();
        assert_eq!(
            json.pointer("/sources/0/updates"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(
            json.pointer("/sources/0/installed"),
            Some(&serde_json::Value::Null)
        );
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn check_prints_the_count_and_exits_by_state() {
        let mut scan = scan_with(Vec::new(), Vec::new(), true);
        for s in scan.sources.iter_mut() {
            s.last_scanned = Some(Utc::now());
        }
        assert_eq!(check_line(Some(&scan)), ("0".to_string(), 0));
        scan.updates.push(upd("a", SourceId::pacman()));
        assert_eq!(check_line(Some(&scan)), ("1".to_string(), 1));
        // A failed check makes the count a floor, and the state unknown.
        scan.sources[0].scan_error = Some("checkupdates exited 1".to_string());
        assert_eq!(check_line(Some(&scan)), ("1+".to_string(), 2));
        assert_eq!(check_line(None), ("?".to_string(), 2));
    }

    fn filter(only: &[&str], disable: &[&str]) -> SourceFilter {
        SourceFilter {
            only: only.iter().map(|s| s.to_string()).collect(),
            disable: disable.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// A source listed but not checkable (cargo without cargo-update) is a
    /// floor, never "up to date" — `--only cargo` must not print `0` (#30).
    #[test]
    fn an_inventory_only_source_makes_the_count_a_floor() {
        let mut scan = scan_with(Vec::new(), Vec::new(), true);
        for s in scan.sources.iter_mut() {
            s.last_scanned = Some(Utc::now());
        }
        assert_eq!(check_line(Some(&scan)), ("0".to_string(), 0));
        scan.sources[0].available = false;
        // Nothing installed from it: nothing is unknown.
        assert_eq!(check_line(Some(&scan)), ("0".to_string(), 0));
        let id = scan.sources[0].id.clone();
        scan.packages.push(pkg("foo", id));
        assert_eq!(check_line(Some(&scan)), ("0+".to_string(), 2));
    }

    /// pacman's repo warnings go with pacman: `--only flatpak` must not say
    /// "updates will fail" over a pacman repo (#30).
    #[test]
    fn leaving_pacman_out_drops_its_repo_warnings() {
        let mut scan = scan_with(Vec::new(), Vec::new(), true);
        scan.repo_arch = crate::providers::pacman::RepoArch {
            accepted: vec!["x86_64".to_string()],
            served: vec![("core".to_string(), "aarch64".to_string())],
        };
        assert!(crate::analyzer::outranked::arch_summary(&scan).is_some());
        let mut kept = scan.clone();
        filter(&["pacman"], &[]).narrow(&mut kept).unwrap();
        assert!(crate::analyzer::outranked::arch_summary(&kept).is_some());
        let mut linux = pkg("linux", SourceId::pacman());
        linux.repo_version = Some(("core".to_string(), "9-1".to_string()));
        scan.packages.push(linux);
        filter(&["flatpak"], &[]).narrow(&mut scan).unwrap();
        assert!(scan.packages.iter().all(|p| p.repo_version.is_none()));
        assert!(crate::analyzer::outranked::arch_summary(&scan).is_none());
        // The reboot check still sees the installed kernel.
        assert!(scan.packages.iter().any(|p| p.name == "linux"));
    }

    /// `--disable` a failing source and the count is an answer again; the
    /// row, its updates and the headline all go with it (#30).
    #[test]
    fn a_narrowed_scan_counts_only_the_sources_asked_for() {
        let mut scan = scan_with(
            Vec::new(),
            vec![
                upd("a", SourceId::pacman()),
                upd("app", SourceId::flatpak()),
            ],
            true,
        );
        for s in scan.sources.iter_mut() {
            s.last_scanned = Some(Utc::now());
        }
        scan.sources[0].scan_error = Some("checkupdates exited 1".to_string());
        assert_eq!(check_line(Some(&scan)), ("2+".to_string(), 2));

        let mut off = scan.clone();
        filter(&[], &["pacman"]).narrow(&mut off).unwrap();
        assert_eq!(check_line(Some(&off)), ("1".to_string(), 1));
        let text = render_status(&off, &plain_styles());
        assert!(text.starts_with("1 update available"), "{text}");
        assert!(
            !text.lines().any(|l| l.trim_start().starts_with("pacman ")),
            "{text}"
        );

        let mut only = scan.clone();
        filter(&["pacman"], &[]).narrow(&mut only).unwrap();
        assert_eq!(check_line(Some(&only)), ("1+".to_string(), 2));
        assert_eq!(only.updates.len(), 1);
        assert_eq!(only.updates[0].source_id, SourceId::pacman());
    }

    #[test]
    fn narrowing_by_an_unknown_id_fails_and_leaves_the_scan_alone() {
        let mut scan = scan_with(Vec::new(), vec![upd("a", SourceId::pacman())], true);
        let before = scan.clone();
        let err = filter(&["pacmna"], &[]).narrow(&mut scan).unwrap_err();
        assert!(
            err.to_string().contains("unknown source \"pacmna\""),
            "{err}"
        );
        assert_eq!(scan, before);
    }

    #[test]
    fn render_row_shows_name_counts_and_availability() {
        let s = plain_styles();
        let summary = SourceSummary {
            available: true,
            installed: 1568,
            updates: 0,
        };
        let row = render_row("pacman", &summary, &s);
        assert!(row.starts_with("  pacman"), "row was: {row:?}");
        assert!(row.contains("1568"));
        assert!(row.ends_with("● ok"));
    }

    #[test]
    fn forced_plain_row_uses_ascii_glyphs() {
        let s = ascii_styles();
        let summary = SourceSummary {
            available: true,
            installed: 1568,
            updates: 0,
        };
        assert!(render_row("pacman", &summary, &s).ends_with("* ok"));
    }

    #[test]
    fn rows_align_the_status_column_regardless_of_number_width() {
        let s = plain_styles();
        let wide = render_row(
            "pacman",
            &SourceSummary {
                available: true,
                installed: 1568,
                updates: 12,
            },
            &s,
        );
        let narrow = render_row(
            "flatpak",
            &SourceSummary {
                available: true,
                installed: 0,
                updates: 0,
            },
            &s,
        );
        // Despite different number widths, the STATUS column starts at the same
        // offset in both rows.
        assert_eq!(
            wide.find("● ok"),
            narrow.find("● ok"),
            "status column misaligned:\n{wide}\n{narrow}"
        );
    }

    #[test]
    fn render_row_unavailable_uses_the_unavailable_glyph() {
        let s = plain_styles();
        let summary = SourceSummary {
            available: false,
            installed: 0,
            updates: 0,
        };
        let row = render_row("flatpak", &summary, &s);
        assert!(row.ends_with("○ not found"), "row was: {row:?}");
    }

    #[test]
    fn headline_says_up_to_date_when_no_updates() {
        let s = plain_styles();
        let scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        let text = render_status(&scan, &s);
        assert!(text.starts_with("up to date"), "text was:\n{text}");
        assert!(text.contains("SOURCE"));
        assert!(text.contains("INSTALLED"));
    }

    #[test]
    fn headline_counts_updates_with_correct_plural() {
        let s = plain_styles();
        let one = scan_with(
            vec![pkg("a", SourceId::pacman())],
            vec![upd("a", SourceId::pacman())],
            true,
        );
        assert!(render_status(&one, &s).starts_with("1 update available"));

        let many = scan_with(
            Vec::new(),
            vec![
                upd("a", SourceId::pacman()),
                upd("b", SourceId::pacman()),
                upd("c", SourceId::pacman()),
            ],
            true,
        );
        assert!(render_status(&many, &s).starts_with("3 updates available"));
    }

    #[test]
    fn failed_check_is_unknown_beside_a_healthy_source() {
        let mut scan = scan_with(
            vec![pkg("app", SourceId::flatpak())],
            vec![upd("app", SourceId::flatpak())],
            true,
        );
        scan.sources[0].scan_error = Some("checkupdates exited with code 1".to_string());
        let text = render_status(&scan, &plain_styles());
        assert!(text.starts_with("1 update found · 1 scan failed"), "{text}");
        let pacman = text
            .lines()
            .find(|l| l.trim_start().starts_with("pacman "))
            .unwrap();
        let flatpak = text
            .lines()
            .find(|l| l.trim_start().starts_with("flatpak "))
            .unwrap();
        assert!(
            pacman.contains("scan failed") && pacman.contains('—'),
            "{pacman}"
        );
        assert!(flatpak.contains("1") && flatpak.contains("ok"), "{flatpak}");
        assert!(text.contains("checkupdates exited with code 1"), "{text}");
    }

    #[test]
    fn listed_only_source_does_not_make_zero_mean_up_to_date() {
        let mut scan = scan_with(Vec::new(), Vec::new(), true);
        scan.packages.push(pkg("tool", SourceId::cargo()));
        scan.sources.push(Source {
            id: SourceId::cargo(),
            kind: SourceKind::Cargo,
            available: false,
            last_scanned: Some(scan.scanned_at),
            accurate_updates: false,
            scan_error: None,
        });
        let text = render_status(&scan, &plain_styles());
        assert!(
            text.starts_with("0 updates found · cargo unchecked"),
            "{text}"
        );
    }

    #[test]
    fn render_status_has_no_ansi_in_no_color_mode() {
        let s = plain_styles();
        let scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        assert!(!render_status(&scan, &s).contains('\u{1b}'));
    }

    /// A degraded aur source says which capability is missing and what
    /// restores it. "not found" alone is the generic note design §3 rules out
    /// — it tells you nothing about what to do next.
    #[test]
    fn a_missing_helper_reads_as_inactive_and_the_note_names_the_fix() {
        use crate::providers::aur::HelperChoice;
        let mut scan = scan_with(Vec::new(), Vec::new(), true);
        scan.packages.push(pkg("tool", SourceId::aur()));
        scan.sources.push(Source {
            id: SourceId::aur(),
            kind: SourceKind::Aur,
            available: false,
            last_scanned: None,
            accurate_updates: true,
            scan_error: None,
        });
        scan.aur_helper = HelperChoice::None;
        let out = render_status(&scan, &ascii_styles());
        // The row reads as inactive rather than broken — it lists AUR
        // packages perfectly well, it just cannot check them (2026-09-12).
        let row = out
            .lines()
            .find(|l| l.trim_start().starts_with("aur "))
            .expect("aur row");
        assert!(row.contains("no helper"), "row: {row:?}");
        assert!(
            !row.contains("not found"),
            "the source is not missing: {row:?}"
        );
        // No count, because nothing checked.
        assert!(row.contains('—'), "a count was claimed: {row:?}");
        assert!(
            out.contains("install paru, yay or pikaur for update detection"),
            "note missing:\n{out}"
        );
    }

    /// Using a different helper than the one configured is exactly the
    /// unexplained behaviour design §2 rules out, so it is said out loud even
    /// though the source is working.
    #[test]
    fn packages_no_repo_can_reach_are_reported_before_an_update_runs() {
        // The machine this was built on cannot demonstrate it any more — its
        // repos were put back — so the positive path is exercised here: a
        // CachyOS rebuild stranded when the repo that built it went away.
        let mut scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        let mut php = pkg("php", SourceId::pacman());
        php.version = "8.5.10-2".to_string();
        php.packager = Some("CachyOS <x@y>".to_string());
        php.repo_version = Some(("extra".to_string(), "8.5.10-1".to_string()));
        scan.packages.push(php);

        let text = render_status(&scan, &plain_styles());
        assert!(
            text.contains("1 package no configured repo can reach"),
            "the finding is missing:\n{text}"
        );
        assert!(text.contains("CachyOS"), "who built it:\n{text}");
        // And it is not counted as an available update, which it is not.
        assert!(!text.contains("1 update available"), "{text}");
    }

    #[test]
    fn an_ordinary_pending_update_is_not_reported_as_stranded() {
        let mut scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        let mut bash = pkg("bash", SourceId::pacman());
        bash.version = "5.3.15-1".to_string();
        bash.repo_version = Some(("core".to_string(), "5.3.15-2".to_string()));
        scan.packages.push(bash);
        let text = render_status(&scan, &plain_styles());
        assert!(!text.contains("no configured repo can reach"), "{text}");
    }

    #[test]
    fn inventory_only_sources_with_packages_get_a_row() {
        // The bug this pins: the table named its rows, so `cargo` was
        // scanned, cached, and then invisible. A source added later has to
        // appear without this renderer learning its name.
        let mut scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        scan.packages.push(pkg("tool", SourceId::cargo()));
        scan.sources.push(Source {
            id: SourceId::cargo(),
            kind: crate::model::SourceKind::Cargo,
            available: false,
            last_scanned: None,
            accurate_updates: false,
            scan_error: None,
        });
        let text = render_status(&scan, &plain_styles());
        assert!(text.contains("cargo"), "no cargo row:\n{text}");
        // The row says why it cannot update, in the width a table cell has…
        // Inactive, not broken: "inventory" with no count, and no marker.
        let row = text
            .lines()
            .find(|l| l.trim_start().starts_with("cargo "))
            .expect("cargo row");
        assert!(row.contains("inventory"), "row: {row:?}");
        assert!(!row.contains("! "), "marked as a problem: {row:?}");
        assert!(
            !row.contains("not found"),
            "the source is not missing: {row:?}"
        );
        assert!(row.contains('—'), "a count was claimed: {row:?}");
        // …and the note below names the tool and how to get it.
        assert!(
            text.contains("install cargo-update"),
            "the note should name the tool:\n{text}"
        );
    }

    #[test]
    fn a_stale_pin_is_reported_even_though_the_source_works() {
        use crate::providers::aur::{AurHelper, HelperChoice};
        let mut scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        scan.packages.push(pkg("tool", SourceId::aur()));
        scan.sources.push(Source {
            id: SourceId::aur(),
            kind: SourceKind::Aur,
            available: true,
            last_scanned: None,
            accurate_updates: true,
            scan_error: None,
        });
        scan.aur_helper = HelperChoice::FellBack {
            configured: "yay".to_string(),
            to: AurHelper::Paru,
        };
        let out = render_status(&scan, &ascii_styles());
        assert!(out.contains("* ok"), "source should still read ok:\n{out}");
        assert!(out.contains("config asks for yay"), "{out}");
        assert!(out.contains("using paru"), "{out}");
    }

    #[test]
    fn a_held_db_lock_is_named_and_a_free_one_is_silent() {
        use crate::model::Confidence;
        let scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        let held = DbLock::Held {
            pid: 4242,
            name: "pacman".into(),
            confidence: Confidence::Inferred,
        };
        let out = render_status_since(&scan, None, &held, Some("sudo"), &ascii_styles(), false);
        assert!(out.contains("likely held by pacman (pid 4242)"), "{out}");
        let out = render_status_since(
            &scan,
            None,
            &DbLock::Stale,
            Some("doas"),
            &ascii_styles(),
            false,
        );
        assert!(out.contains("doas rm /var/lib/pacman/db.lck"), "{out}");
        let out = render_status(&scan, &ascii_styles());
        assert!(!out.contains("db.lck") && !out.contains("locked"), "{out}");
    }

    #[test]
    fn a_stale_core_mirror_is_reported_with_a_command_that_writes_nothing() {
        use crate::providers::mirror::MirrorCheck;
        let mut scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        let check = |mirror| MirrorCheck {
            server: "https://archlinux.cachyos.org/repo/core/os/x86_64".into(),
            mirror,
            reference: Some(1_793_902_445),
        };
        scan.mirror = Some(check(Some(1_793_902_445 - 3 * 86_400)));
        let out = render_status(&scan, &ascii_styles());
        assert!(
            out.contains("core mirror archlinux.cachyos.org is 3 days behind Arch"),
            "{out}"
        );
        assert!(out.contains("reflector --latest 20 --sort rate"), "{out}");
        assert!(!out.contains("--save"), "{out}");

        scan.mirror = Some(check(None));
        let out = render_status(&scan, &ascii_styles());
        assert!(out.contains("staleness unknown"), "{out}");
        assert!(!out.contains("reflector"), "{out}");

        // Current, or offline: no line at all.
        scan.mirror = Some(check(Some(1_793_902_445 - 600)));
        assert!(!render_status(&scan, &ascii_styles()).contains("mirror"));
        scan.mirror = None;
        assert!(!render_status(&scan, &ascii_styles()).contains("mirror"));
    }

    #[test]
    fn a_stale_running_kernel_is_reported_and_a_current_one_is_silent() {
        use crate::analyzer::kernel::RunningKernel;
        let mut scan = scan_with(
            vec![Package {
                name: "linux-cachyos".to_string(),
                version: "7.2.3-1".to_string(),
                ..pkg("linux-cachyos", SourceId::pacman())
            }],
            Vec::new(),
            true,
        );
        scan.kernel = Some(RunningKernel {
            release: "7.2.2-1-cachyos".to_string(),
            modules_present: true,
            updated: Vec::new(),
        });
        let out = render_status(&scan, &ascii_styles());
        assert!(out.contains("reboot required"), "reboot missing:\n{out}");
        assert!(out.contains("7.2.2-1-cachyos"), "{out}");
        assert!(out.contains("7.2.3-1-cachyos"), "{out}");

        // Running what is installed: no row at all.
        scan.packages[0].version = "7.2.2-1".to_string();
        let out = render_status(&scan, &ascii_styles());
        assert!(
            !out.contains("reboot"),
            "furniture on a healthy system:\n{out}"
        );
    }

    /// Nothing to explain, nothing printed — the note must not become a line
    /// of permanent furniture on a healthy system.
    #[test]
    fn a_working_helper_prints_no_note() {
        use crate::providers::aur::{AurHelper, HelperChoice};
        let mut scan = scan_with(Vec::new(), Vec::new(), true);
        scan.sources.push(Source {
            id: SourceId::aur(),
            kind: SourceKind::Aur,
            available: true,
            last_scanned: None,
            accurate_updates: true,
            scan_error: None,
        });
        scan.aur_helper = HelperChoice::Detected(AurHelper::Paru);
        let out = render_status(&scan, &ascii_styles());
        assert!(!out.contains("aur:"), "unexpected note:\n{out}");
        assert!(!out.contains("no helper"), "{out}");
    }

    /// No aur source configured at all → no aur row, and so no aur note
    /// either, whatever the helper state happens to be.
    #[test]
    fn no_aur_source_means_no_note() {
        use crate::providers::aur::HelperChoice;
        let mut scan = scan_with(Vec::new(), Vec::new(), true);
        scan.aur_helper = HelperChoice::None;
        let out = render_status(&scan, &ascii_styles());
        assert!(!out.contains("aur"), "{out}");
    }

    /// A stale pin leaves the source working, so the row would read a clean
    /// "ok" and the note below it is easy to read straight past. The row
    /// carries the warning marker itself.
    #[test]
    fn a_working_but_degraded_aur_row_is_marked() {
        use crate::providers::aur::{AurHelper, HelperChoice};
        let mut scan = scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true);
        scan.packages.push(pkg("tool", SourceId::aur()));
        scan.sources.push(Source {
            id: SourceId::aur(),
            kind: SourceKind::Aur,
            available: true,
            last_scanned: Some(Utc::now()),
            accurate_updates: true,
            scan_error: None,
        });
        scan.aur_helper = HelperChoice::FellBack {
            configured: "yay".to_string(),
            to: AurHelper::Paru,
        };
        let out = render_status(&scan, &ascii_styles());
        let row = out
            .lines()
            .find(|l| l.trim_start().starts_with("aur"))
            .expect("aur row");
        assert!(row.ends_with("! ok"), "row was: {row:?}");
        // pacman is healthy and must stay unmarked.
        let pacman = out
            .lines()
            .find(|l| l.trim_start().starts_with("pacman"))
            .expect("pacman row");
        assert!(pacman.ends_with("* ok"), "row was: {pacman:?}");
    }

    /// The marker rides on the note, not on availability: every state that
    /// prints a note marks its row, and every state that does not, does not.
    #[test]
    fn the_marker_means_a_surprise_and_the_note_means_an_explanation() {
        use crate::providers::aur::{AurHelper, HelperChoice};
        // These were coupled: anything with a note got the `!` marker. They
        // are different questions (user decision 2026-09-12). The marker is
        // for a source that *works* but is not what the config asked for —
        // nothing else on the row would say so. A source missing its optional
        // tool reads as unavailable already, and marking it says something
        // went wrong when nothing did.
        let cases = [
            // choice, available, marker, note
            (HelperChoice::Detected(AurHelper::Paru), true, false, false),
            (HelperChoice::Pinned(AurHelper::Yay), true, false, false),
            (
                HelperChoice::FellBack {
                    configured: "yay".to_string(),
                    to: AurHelper::Paru,
                },
                true,
                true,
                true,
            ),
            (HelperChoice::None, false, false, true),
            (
                HelperChoice::ConfiguredMissing {
                    configured: "trizen".to_string(),
                },
                false,
                false,
                true,
            ),
        ];
        for (choice, available, expect_mark, expect_note) in cases {
            let mut scan = scan_with(Vec::new(), Vec::new(), true);
            scan.packages.push(pkg("tool", SourceId::aur()));
            scan.sources.push(Source {
                id: SourceId::aur(),
                kind: SourceKind::Aur,
                available,
                last_scanned: Some(Utc::now()),
                accurate_updates: true,
                scan_error: None,
            });
            scan.aur_helper = choice.clone();
            let out = render_status(&scan, &ascii_styles());
            let row = out
                .lines()
                .find(|l| l.trim_start().starts_with("aur "))
                .expect("aur row");
            assert_eq!(row.contains("! "), expect_mark, "{choice:?} row: {row:?}");
            assert_eq!(
                out.contains("aur: "),
                expect_note,
                "{choice:?} note presence"
            );
        }
    }

    /// brew's scan never refreshes its index (#17): its row and the summary
    /// say the count is a floor, never "up to date".
    fn with_cached_brew(updates: Vec<PendingUpdate>) -> ScanResult {
        let mut scan = scan_with(vec![pkg("gcc", SourceId::brew())], updates, true);
        // Every other source settled, so only the floor is in question.
        for s in &mut scan.sources {
            s.last_scanned = Some(scan.scanned_at);
        }
        scan.sources.push(Source {
            id: SourceId::brew(),
            kind: SourceKind::Brew,
            available: true,
            last_scanned: Some(scan.scanned_at),
            accurate_updates: false,
            scan_error: None,
        });
        scan
    }

    #[test]
    fn a_cached_index_is_never_up_to_date() {
        let text = render_status(&with_cached_brew(Vec::new()), &plain_styles());
        assert!(
            text.starts_with("no updates found · brew from a cached index"),
            "{text}"
        );
        let row = text
            .lines()
            .find(|l| l.trim_start().starts_with("brew "))
            .expect("brew row");
        assert!(row.contains("0+"), "row: {row:?}");
        assert!(row.contains("ok"), "brew still updates: {row:?}");
        assert!(
            text.contains("brew: counts from a cached index - `brew update` refreshes it"),
            "{text}"
        );
    }

    #[test]
    fn a_cached_index_keeps_its_real_updates() {
        let ups = vec![PendingUpdate {
            package_name: "gcc".to_string(),
            current_version: "15.2.0_1".to_string(),
            available_version: "16.2.0".to_string(),
            source_id: SourceId::brew(),
            size: Default::default(),
        }];
        let text = render_status(&with_cached_brew(ups), &plain_styles());
        assert!(text.starts_with("1+ update found · brew"), "{text}");
    }

    #[test]
    fn check_line_reads_a_cached_index_as_a_floor() {
        assert_eq!(
            check_line(Some(&with_cached_brew(Vec::new()))),
            ("0+".to_string(), 2)
        );
    }

    #[test]
    fn check_line_a_floor_with_pending_updates_exits_1() {
        let ups = vec![PendingUpdate {
            package_name: "gcc".to_string(),
            current_version: "15.2.0_1".to_string(),
            available_version: "16.2.0".to_string(),
            source_id: SourceId::brew(),
            size: Default::default(),
        }];
        assert_eq!(
            check_line(Some(&with_cached_brew(ups))),
            ("1+".to_string(), 1)
        );
    }

    #[test]
    fn the_floor_marker_keeps_the_digits_aligned() {
        let mut scan = with_cached_brew(Vec::new());
        scan.packages.push(pkg("a", SourceId::pacman()));
        let text = render_status(&scan, &plain_styles());
        let col = |name: &str| {
            let row = text
                .lines()
                .find(|l| l.trim_start().starts_with(name))
                .expect("row");
            let digit = row.rfind(|c: char| c.is_ascii_digit()).expect("digit");
            (digit, row.to_string())
        };
        let (pacman, a) = col("pacman ");
        let (brew, b) = col("brew ");
        assert_eq!(pacman, brew, "\n{a}\n{b}");
    }

    #[test]
    fn a_live_source_row_has_no_floor_marker() {
        let text = render_status(
            &scan_with(vec![pkg("a", SourceId::pacman())], Vec::new(), true),
            &plain_styles(),
        );
        assert!(!text.contains('+'), "{text}");
        assert!(text.starts_with("up to date"), "{text}");
    }
    #[test]
    fn unchecked_aur_has_no_counts() {
        let mut scan = scan_with(vec![], vec![], true);
        let a = &mut scan.sources[1];
        a.id = SourceId::aur();
        a.kind = SourceKind::Aur;
        a.last_scanned = None;
        let text = render_status(&scan, &plain_styles());
        assert!(
            text.contains("aur unchecked")
                && text
                    .lines()
                    .any(|l| l.trim_start().starts_with("aur") && l.matches('—').count() == 2),
            "{text}"
        );
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, None, &DbLock::Free).unwrap()).unwrap();
        for k in ["installed", "updates"] {
            assert!(json["sources"][1][k].is_null());
        }
    }
    #[test]
    fn notification_policy_keeps_uncertainty() {
        use Notifications::*;
        let mut s = scan_with(vec![], vec![], true);
        s.sources[0].scan_error = Some("timeout".into());
        assert_eq!(notification(&s, OnUpdates), None);
        assert!(notification(&s, Always).unwrap().contains("incomplete"));
        s.updates.push(upd("a", SourceId::flatpak()));
        assert_eq!(notification(&s, Never), None);
        assert!(
            notification(&s, OnUpdates)
                .unwrap()
                .contains("1 (incomplete")
        );
    }
}
