//! `paclens cleanup` — print the reclaimable-space report to stdout.
//!
//! The headless twin of the TUI cleanup screen, reading the same analyzer
//! output so the two can never disagree about what is reclaimable (P5).
//!
//! **Advisory only.** Every suggestion is copiable text for the reader to run,
//! never something paclens executes — the cleanup screen deliberately has no
//! action keys, and a headless version that quietly gained `--yes` would be a
//! way around that rather than a feature (design §5).

use std::path::Path;

use super::output::{self, OutputFormat};

use crate::analyzer::DepGraph;
use crate::cli::style::Styles;
use crate::config::Config;
use crate::format::human_bytes;
use crate::model::ScanResult;
use crate::providers::SystemCommandRunner;
use crate::scanner;

pub fn run(
    config: &Config,
    refresh: bool,
    config_path: Option<&Path>,
    all: bool,
    format: OutputFormat,
    styles: &Styles,
) -> anyhow::Result<()> {
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let scan = scanner::load_or_scan(&runner, config, refresh, config_path)?;
    let graph = DepGraph::build(&scan);
    if format == OutputFormat::Json {
        print!(
            "{}",
            render_json(
                &scan,
                &graph,
                &config.cleanup.orphan_ignore,
                config.scan.stale_services,
            )?
        );
        return Ok(());
    }
    print!(
        "{}",
        render_cleanup_with(
            &scan,
            &graph,
            styles,
            &config.cleanup.diff_prog,
            &config.cleanup.orphan_ignore,
            all,
        )
    );
    Ok(())
}

#[derive(serde::Serialize)]
struct CleanupLists<'a> {
    #[serde(skip)]
    orphans: Vec<(String, Option<u64>)>,
    /// Orphans only needed to build AUR packages, and which (#34).
    build_only: std::collections::BTreeMap<String, Vec<String>>,
    unused: Vec<&'a crate::model::Package>,
    largest: Vec<&'a crate::model::Package>,
}

/// An orphan is a question, not an answer: each one says why it may still be
/// needed, so that nobody reads the list as one to delete.
#[derive(serde::Serialize)]
struct Orphan {
    name: String,
    size_bytes: Option<u64>,
    may_be_needed: String,
}

fn may_be_needed(name: &str, scan: &ScanResult, build_only: Option<&Vec<String>>) -> String {
    if crate::planner::machine_needs(name) {
        return "this machine may not start without it".into();
    }
    if let Some(built) = build_only {
        return format!("needed to build {}", built.join(", "));
    }
    let provides = scan.packages.iter().filter(|p| p.name == name);
    let mut names: Vec<&str> = provides
        .flat_map(|p| &p.provides)
        .filter_map(|v| v.split('=').next())
        .collect();
    names.push(name);
    let uses = |p: &&crate::model::Package| {
        let deps = p.optional_deps.iter();
        let mut deps = deps.filter_map(|dep| dep.split([':', '<', '>', '=']).next());
        deps.any(|dep| names.contains(&dep.trim()))
    };
    let users = scan.packages.iter().filter(uses);
    let users: Vec<&str> = users.map(|p| p.name.as_str()).collect();
    if !users.is_empty() {
        return format!("optional for {}", users.join(", "));
    }
    format!("no package needs it, but you may run it yourself: paclens why {name}")
}

fn cleanup_lists<'a>(
    scan: &'a ScanResult,
    graph: &DepGraph,
    orphan_ignore: &[String],
) -> CleanupLists<'a> {
    let size_of = |name: &str| {
        scan.packages
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.size_bytes)
    };
    // Largest first: size is what makes an orphan worth a look.
    let mut orphans: Vec<(String, Option<u64>)> = graph
        .orphans_ignoring(scan, orphan_ignore)
        .into_iter()
        .map(|n| {
            let size = size_of(&n);
            (n, size)
        })
        .collect();
    orphans.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut unused: Vec<_> = graph.unused_runtimes(scan);
    unused.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.name.cmp(&b.name))
    });
    let names: Vec<String> = orphans.iter().map(|(n, _)| n.clone()).collect();
    // Installed size is a package's own files, and no two packages own the
    // same file, so these figures do not overlap (design §3).
    let mut largest: Vec<&crate::model::Package> = scan
        .packages
        .iter()
        .filter(|p| p.size_bytes.is_some())
        .collect();
    largest.sort_by_key(|p| std::cmp::Reverse(p.size_bytes));
    CleanupLists {
        orphans,
        build_only: DepGraph::build_only(scan, &names),
        unused,
        largest,
    }
}

// The text caveat accompanies every nonempty stale-services block, regardless
// of uid; expose that same coverage rather than infer it from a unit's scope.
fn stale_services_scope(stale: &[crate::analyzer::StaleUnit]) -> Option<&'static str> {
    (!stale.is_empty()).then_some("user")
}

fn render_json(
    scan: &ScanResult,
    graph: &DepGraph,
    orphan_ignore: &[String],
    check_stale_services: bool,
) -> anyhow::Result<String> {
    let stale = check_stale_services.then(|| crate::analyzer::stale_units(&scan.stale_processes));
    #[derive(serde::Serialize)]
    struct CleanupJson<'a> {
        cache_sizes: &'a crate::model::CacheSizes,
        orphans: Vec<Orphan>,
        #[serde(flatten)]
        lists: CleanupLists<'a>,
        pacfiles: Vec<&'a crate::analyzer::pacfiles::PacFile>,
        stale_services_scope: Option<&'static str>,
        stale_services: Option<Vec<crate::analyzer::StaleUnit>>,
        stale_services_confidence: crate::model::Confidence,
        unowned: Vec<&'a crate::model::Package>,
    }
    let lists = cleanup_lists(scan, graph, orphan_ignore);
    let orphans = lists.orphans.iter().map(|(name, size_bytes)| Orphan {
        name: name.clone(),
        size_bytes: *size_bytes,
        may_be_needed: may_be_needed(name, scan, lists.build_only.get(name)),
    });
    // JSON lists everything: SHOWN and --all are text presentation only.
    output::json(
        "cleanup",
        &CleanupJson {
            cache_sizes: &scan.cache_sizes,
            orphans: orphans.collect(),
            lists,
            pacfiles: crate::analyzer::pacfiles::review_order(&scan.pacfiles),
            stale_services_scope: stale.as_deref().and_then(stale_services_scope),
            stale_services: stale,
            stale_services_confidence: crate::model::Confidence::Inferred,
            unowned: crate::analyzer::provenance::unowned(&scan.packages),
        },
    )
}

/// How many names a list shows before "… n more" — `--all` lifts it.
const SHOWN: usize = 5;

/// The whole report: one block per finding, its figure on the first line and
/// what to run right under it, so a command never sits far from the thing it
/// fixes. Every finding gets its first line even when the answer is "none" —
/// a report that only speaks up when something is wrong leaves you wondering
/// whether it looked. Pure (no IO), so the plain rendering is testable.
fn render_cleanup_with(
    scan: &ScanResult,
    graph: &DepGraph,
    s: &Styles,
    diff_prog: &str,
    orphan_ignore: &[String],
    all: bool,
) -> String {
    use crate::analyzer::pacfiles;
    let pacfiles = pacfiles::review_order(&scan.pacfiles);
    let stale = crate::analyzer::stale_units(&scan.stale_processes);
    let unowned = crate::analyzer::provenance::unowned(&scan.packages);
    let diff = pacfiles::diff_program(diff_prog, std::env::var("DIFFPROG").ok().as_deref());
    let CleanupLists {
        orphans,
        build_only,
        unused,
        largest,
    } = cleanup_lists(scan, graph, orphan_ignore);
    let orphan_bytes: u64 = orphans.iter().filter_map(|(_, b)| *b).sum();
    let unused_bytes: u64 = unused.iter().filter_map(|p| p.size_bytes).sum();
    let sizes = &scan.cache_sizes;

    let limit = if all { usize::MAX } else { SHOWN };
    let more = |total: usize| (total > limit).then(|| s.dim(&format!("+{} more", total - limit)));
    let mut out = String::new();
    let mut findings = 0;
    let head = |out: &mut String, label: &str, value: String| {
        out.push_str(&format!("{} {value}\n", s.title(&format!("{label:16}"))));
    };
    let detail = |out: &mut String, line: String| out.push_str(&format!("  {line}\n"));
    let command = |out: &mut String, cmd: String| out.push_str(&format!("  $ {cmd}\n"));

    if !all {
        return compact_report(
            CompactInput {
                cache: sizes,
                helper: scan.aur_helper.helper(),
                orphans: (orphans.len(), orphan_bytes),
                build_only: build_only.len(),
                unused: (unused.len(), unused_bytes),
                pacfiles: pacfiles.len(),
                stale: &stale,
                unowned: unowned.len(),
                review: pacfiles::review_all_command(&diff),
            },
            s,
        );
    }
    // --- caches ---
    head(
        &mut out,
        "pacman cache",
        pacman_cache_value(
            sizes.pacman_cache_bytes,
            sizes.pacman_cache_reclaimable_bytes,
            s,
        ),
    );
    // Only suggest what would do something: an 11 GiB cache that reclaims
    // nothing carries no command.
    if sizes.pacman_cache_reclaimable_bytes.is_some_and(|b| b > 0) {
        findings += 1;
        command(&mut out, sizes.paccache.clone());
    }
    // Named for the helper in use, not paru. No helper, no figure.
    if let (Some(b), Some(helper)) = (sizes.aur_cache_bytes, scan.aur_helper.helper()) {
        findings += 1;
        head(&mut out, &format!("{} cache", helper.bin()), human_bytes(b));
        command(&mut out, helper.clean_command().join(" "));
    }

    // --- orphans ---
    if orphans.is_empty() {
        head(&mut out, "orphans", s.dim("none"));
    } else {
        findings += 1;
        head(
            &mut out,
            "orphans",
            format!(
                "{} {} {}",
                orphans.len(),
                s.bullet(),
                human_bytes(orphan_bytes)
            ),
        );
        let sized = |(n, b): &(String, Option<u64>)| match b {
            Some(b) => format!("{n} {}", s.dim(&human_bytes(*b))),
            None => n.clone(),
        };
        let (built, other): (Vec<_>, Vec<_>) = orphans
            .iter()
            .partition(|(n, _)| build_only.contains_key(n));
        if !other.is_empty() {
            let names: Vec<String> = other.into_iter().map(sized).collect();
            detail(&mut out, names.join(", "));
        }
        // What an AUR build left behind: nothing at runtime needs it (#34).
        for orphan in built {
            let users = build_only
                .get(&orphan.0)
                .map(|v| v.join(", "))
                .unwrap_or_default();
            detail(
                &mut out,
                format!(
                    "{} {}",
                    sized(orphan),
                    s.dim(&format!("{} only to build {users}", s.bullet()))
                ),
            );
        }
        // Per item, never batched (design §3): read why, then remove one.
        command(&mut out, "paclens why <name>".to_string());
    }

    // --- unused runtimes ---
    if unused.is_empty() {
        head(&mut out, "unused runtimes", s.dim("none"));
    } else {
        findings += 1;
        head(
            &mut out,
            "unused runtimes",
            format!(
                "{} {} {}",
                unused.len(),
                s.bullet(),
                human_bytes(unused_bytes)
            ),
        );
        let mut names: Vec<String> = unused.iter().take(limit).map(|p| p.name.clone()).collect();
        names.extend(more(unused.len()));
        detail(&mut out, names.join(", "));
        command(&mut out, "flatpak uninstall --unused".to_string());
    }

    // --- config leftovers ---
    if pacfiles.is_empty() {
        head(&mut out, "config files", s.dim("none"));
    } else {
        findings += 1;
        head(
            &mut out,
            "config files",
            format!(
                "{} {}",
                pacfiles.len(),
                s.dim("left beside your config by upgrades")
            ),
        );
        for f in pacfiles.iter().take(limit) {
            detail(&mut out, format!("{} {}", f.base(), s.dim(f.kind.label())));
        }
        if let Some(m) = more(pacfiles.len()) {
            detail(&mut out, m);
        }
        command(&mut out, pacfiles::review_all_command(&diff));
    }

    // --- stale services ---
    if stale_services_scope(&stale).is_none() {
        head(&mut out, "stale services", s.dim("none"));
    } else {
        findings += 1;
        head(
            &mut out,
            "stale services",
            format!(
                "{} {} {}",
                stale.len(),
                s.dim("running replaced files"),
                s.dim("[inferred]")
            ),
        );
        let mut relog = Vec::new();
        for u in &stale {
            let file = u
                .files
                .first()
                .map(|f| s.dim(&format!(" {} {f} replaced", s.bullet())))
                .unwrap_or_default();
            detail(
                &mut out,
                format!(
                    "{} {}{file}",
                    u.unit,
                    s.dim(&format!("({})", u.processes.join(", ")))
                ),
            );
            // A scope cannot be restarted, and a session-critical service
            // must not become a casual command (design §3).
            match u.restart_command() {
                Some(cmd) => command(&mut out, cmd),
                None => relog.push(u.unit.as_str()),
            }
        }
        if !relog.is_empty() {
            detail(
                &mut out,
                s.dim(&format!("log out and back in for {}", relog.join(", "))),
            );
        }
        detail(
            &mut out,
            s.dim("yours only; system services need root to inspect"),
        );
    }

    // --- what takes the space (#47) ---
    if !largest.is_empty() {
        let total: u64 = largest.iter().filter_map(|p| p.size_bytes).sum();
        head(
            &mut out,
            "largest",
            format!("{} installed in all", human_bytes(total)),
        );
        let names: Vec<String> = largest
            .iter()
            .take(10)
            .map(|p| {
                format!(
                    "{} {}",
                    p.name,
                    s.dim(&human_bytes(p.size_bytes.unwrap_or_default()))
                )
            })
            .collect();
        detail(&mut out, names.join(", "));
    }

    // --- no repository ---
    if unowned.is_empty() {
        head(&mut out, "no repository", s.dim("none"));
    } else {
        findings += 1;
        head(
            &mut out,
            "no repository",
            format!(
                "{} {}",
                unowned.len(),
                s.dim("in no configured repo, so nothing updates them")
            ),
        );
        for (who, n) in crate::analyzer::provenance::by_packager(&unowned) {
            detail(&mut out, format!("{n} packaged by {who}"));
        }
        let mut names: Vec<String> = unowned.iter().take(limit).map(|p| p.name.clone()).collect();
        names.extend(more(unowned.len()));
        detail(&mut out, s.dim(&names.join(", ")));
    }

    let headline = if findings == 0 {
        s.summary_ok("nothing to clean up")
    } else {
        s.summary_updates(&crate::format::count(findings, "finding"))
    };
    format!("{}\n{out}", headline)
}

/// What the one-line-per-finding report needs.
struct CompactInput<'a> {
    cache: &'a crate::model::CacheSizes,
    helper: Option<crate::providers::aur::AurHelper>,
    orphans: (usize, u64),
    /// How many of those were only needed to build AUR packages (#34).
    build_only: usize,
    unused: (usize, u64),
    pacfiles: usize,
    stale: &'a [crate::analyzer::StaleUnit],
    unowned: usize,
    review: String,
}

/// The default report: one line per finding — the figure, then the command
/// that acts on it. Clean findings are left out; `--all` lists everything.
fn compact_report(c: CompactInput, s: &Styles) -> String {
    let mut rows: Vec<(String, String, String)> = Vec::new();
    // The total can be unreadable (pacman's leftover download folders belong
    // to its sandbox user) while what can be freed is known.
    let total = c.cache.pacman_cache_bytes.map(human_bytes);
    let row = match (total, c.cache.pacman_cache_reclaimable_bytes) {
        (total, Some(r)) if r > 0 => Some((
            format!(
                "{} {} {} to free",
                total.as_deref().unwrap_or("size unknown"),
                s.bullet(),
                human_bytes(r)
            ),
            c.cache.paccache.clone(),
        )),
        (Some(total), _) => Some((total, String::new())),
        (None, _) => None,
    };
    if let Some((value, cmd)) = row {
        rows.push(("pacman cache".into(), value, cmd));
    }
    if let (Some(b), Some(h)) = (c.cache.aur_cache_bytes, c.helper) {
        rows.push((
            format!("{} cache", h.bin()),
            human_bytes(b),
            h.clean_command().join(" "),
        ));
    }
    if c.orphans.0 > 0 {
        rows.push((
            "orphans".into(),
            format!(
                "{} {} {}",
                c.orphans.0,
                s.bullet(),
                human_bytes(c.orphans.1)
            ) + &match c.build_only {
                0 => String::new(),
                n => format!(" {} {n} build-only", s.bullet()),
            },
            "paclens why <name>".into(),
        ));
    }
    if c.unused.0 > 0 {
        rows.push((
            "runtimes".into(),
            format!(
                "{} unused {} {}",
                c.unused.0,
                s.bullet(),
                human_bytes(c.unused.1)
            ),
            "flatpak uninstall --unused".into(),
        ));
    }
    if c.pacfiles > 0 {
        rows.push(("config files".into(), c.pacfiles.to_string(), c.review));
    }
    if !c.stale.is_empty() {
        let restartable = c
            .stale
            .iter()
            .filter(|u| u.restart_command().is_some())
            .count();
        let cmd = match restartable {
            0 => "log out and back in".to_string(),
            n => format!("{} in --all", crate::format::count(n, "restart")),
        };
        rows.push(("services".into(), format!("{} stale", c.stale.len()), cmd));
    }
    if c.unowned > 0 {
        rows.push(("no repository".into(), c.unowned.to_string(), String::new()));
    }
    // Everything but the cache totals is something to act on.
    let findings = rows.iter().filter(|r| !r.2.is_empty()).count();
    let mut out = if findings == 0 {
        s.summary_ok("nothing to clean up")
    } else {
        s.summary_updates(&format!("{findings} to review"))
    };
    out.push('\n');
    let value_w = rows.iter().map(|r| r.1.chars().count()).max().unwrap_or(0);
    for (label, value, cmd) in &rows {
        let pad = value_w - value.chars().count();
        let line = format!(
            "  {} {value}{}  {cmd}",
            s.dim(&format!("{label:14}")),
            " ".repeat(pad),
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out.push_str(&s.dim("  paclens cleanup --all for the lists\n"));
    out
}

/// The pacman cache figure with its honest reclaimable number beside it. A
/// large cache that frees nothing says so rather than implying a win.
fn pacman_cache_value(total: Option<u64>, reclaimable: Option<u64>, s: &Styles) -> String {
    match (total, reclaimable) {
        (Some(b), Some(0)) => format!(
            "{} {}",
            human_bytes(b),
            s.dim(&format!("{} nothing to reclaim", s.bullet()))
        ),
        (Some(b), Some(r)) => format!(
            "{} {} {} reclaimable",
            human_bytes(b),
            s.bullet(),
            human_bytes(r)
        ),
        (Some(b), None) => human_bytes(b),
        (None, _) => s.dim("-"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ColorTheme;
    use crate::model::{
        CacheSizes, InstallReason, Package, SCHEMA_VERSION, Source, SourceId, SourceKind,
    };
    use crate::providers::aur::{AurHelper, HelperChoice};
    use chrono::Utc;

    fn ascii() -> Styles {
        Styles::resolve(true, ColorTheme::Dark, true)
    }

    fn pkg(name: &str, source: SourceId, reason: InstallReason, size: Option<u64>) -> Package {
        Package {
            installation: None,
            flatpak_ref: None,
            repo_version: None,
            scope: None,
            name: name.to_string(),
            version: "1".to_string(),
            source_id: source,
            install_reason: reason,
            size_bytes: size,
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

    fn scan(packages: Vec<Package>, sizes: CacheSizes) -> ScanResult {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: vec![
                Source {
                    id: SourceId::pacman(),
                    kind: SourceKind::Pacman,
                    available: true,
                    last_scanned: None,
                    accurate_updates: true,
                    scan_error: None,
                },
                Source {
                    id: SourceId::flatpak(),
                    kind: SourceKind::Flatpak,
                    available: true,
                    last_scanned: None,
                    accurate_updates: true,
                    scan_error: None,
                },
            ],
            packages,
            updates: Vec::new(),
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: sizes,
            flatpak_profile_sizes: Default::default(),
            profile_dir_sizes: Default::default(),
            aur_helper: HelperChoice::Detected(AurHelper::Paru),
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

    fn render(scan: &ScanResult) -> String {
        let graph = DepGraph::build(scan);
        render_cleanup_with(scan, &graph, &ascii(), "", &[], true)
    }

    #[test]
    fn json_stale_services_scope_matches_the_text_coverage_caveat() {
        let mut scan = scan(Vec::new(), CacheSizes::default());
        for populated in [false, true] {
            if populated {
                scan.stale_processes
                    .push(crate::analyzer::services::StaleProcess {
                        pid: 42,
                        comm: "pipewire".into(),
                        unit: Some("pipewire.service".into()),
                        scope: Some(crate::analyzer::services::UnitScope::User),
                        file: "/usr/lib/libc.so.6".into(),
                    });
            }
            let graph = DepGraph::build(&scan);
            let json: serde_json::Value =
                serde_json::from_str(&render_json(&scan, &graph, &[], true).unwrap()).unwrap();
            assert_eq!(
                json["stale_services"].as_array().unwrap().len(),
                usize::from(populated)
            );
            let disabled: serde_json::Value =
                serde_json::from_str(&render_json(&scan, &graph, &[], false).unwrap()).unwrap();
            assert_eq!(
                disabled.get("stale_services"),
                Some(&serde_json::Value::Null)
            );
            assert_eq!(
                disabled.get("stale_services_scope"),
                Some(&serde_json::Value::Null)
            );
            let caveat = render(&scan).contains("yours only; system services need root to inspect");
            assert_eq!(caveat, populated);
            let scope = json
                .get("stale_services_scope")
                .expect("explicit coverage field");
            assert_eq!(
                scope,
                &if caveat {
                    serde_json::json!("user")
                } else {
                    serde_json::Value::Null
                }
            );
        }
    }

    #[test]
    fn json_largest_keeps_the_full_text_ranking() {
        let mut packages: Vec<_> = (1..=12)
            .map(|i| {
                pkg(
                    &format!("sized-{i:02}"),
                    SourceId::pacman(),
                    InstallReason::Explicit,
                    Some(i * 100),
                )
            })
            .collect();
        packages.push(pkg(
            "unknown-size",
            SourceId::pacman(),
            InstallReason::Explicit,
            None,
        ));
        let scan = scan(packages, CacheSizes::default());
        let graph = DepGraph::build(&scan);
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, &graph, &[], true).unwrap()).unwrap();
        let largest = json["largest"].as_array().expect("largest package list");
        assert_eq!(largest.len(), 12, "JSON must not apply text's top-ten cap");
        let text = render(&scan);
        let mut previous = 0;
        for (index, package) in largest.iter().enumerate() {
            let number = 12 - index;
            let name = format!("sized-{number:02}");
            assert_eq!(package["name"], name);
            assert_eq!(package["size_bytes"], number * 100);
            if index < 10 {
                let position = text.find(&name).expect("ranked package in text");
                assert!(position > previous, "same rank order in text and JSON");
                previous = position;
            } else {
                assert!(!text.contains(&name), "text still caps at ten");
            }
        }
        assert!(!text.contains("unknown-size"));
    }

    #[test]
    fn json_orphans_use_named_fields_and_keep_unknown_size_null() {
        let scan = scan(
            vec![
                pkg(
                    "large",
                    SourceId::pacman(),
                    InstallReason::Dependency,
                    Some(900),
                ),
                pkg(
                    "unknown",
                    SourceId::pacman(),
                    InstallReason::Dependency,
                    None,
                ),
            ],
            CacheSizes::default(),
        );
        let graph = DepGraph::build(&scan);
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, &graph, &[], true).unwrap()).unwrap();
        let nobody = |name: &str| {
            format!("no package needs it, but you may run it yourself: paclens why {name}")
        };
        assert_eq!(
            json["orphans"],
            serde_json::json!([
                {"name": "large", "size_bytes": 900, "may_be_needed": nobody("large")},
                {"name": "unknown", "size_bytes": null, "may_be_needed": nobody("unknown")},
            ])
        );
    }

    #[test]
    fn every_orphan_says_why_it_may_be_needed() {
        let mut packages: Vec<_> = ["linux-lts", "cmake", "viewer", "app"]
            .map(|name| pkg(name, SourceId::pacman(), InstallReason::Dependency, None))
            .into();
        packages[2].provides = vec!["pdf-viewer=2".into()];
        packages[3].install_reason = InstallReason::Explicit;
        packages[3].optional_deps = vec!["pdf-viewer: to print".into()];
        let mut scan = scan(packages, CacheSizes::default());
        scan.build_deps = [("some-git".to_string(), vec!["cmake".to_string()])].into();
        let graph = DepGraph::build(&scan);
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, &graph, &[], true).unwrap()).unwrap();
        let orphans = json["orphans"].as_array().unwrap();
        let why: Vec<_> = orphans
            .iter()
            .map(|o| {
                (
                    o["name"].as_str().unwrap(),
                    o["may_be_needed"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            why,
            [
                ("cmake", "needed to build some-git"),
                ("linux-lts", "this machine may not start without it"),
                ("viewer", "optional for app"),
            ]
        );
    }

    #[test]
    fn json_lists_all_orphans_with_total_and_reclaimable_cache_bytes() {
        let mut scan = scan(
            (0..7)
                .map(|i| {
                    pkg(
                        &format!("orphan{i}"),
                        SourceId::pacman(),
                        InstallReason::Dependency,
                        Some(100),
                    )
                })
                .collect(),
            CacheSizes {
                pacman_cache_bytes: Some(11000),
                pacman_cache_reclaimable_bytes: Some(0),
                paccache: "paccache -rk3".into(),
                ..Default::default()
            },
        );
        scan.stale_processes
            .push(crate::analyzer::services::StaleProcess {
                pid: 42,
                comm: "pipewire".into(),
                unit: Some("pipewire.service".into()),
                scope: Some(crate::analyzer::services::UnitScope::User),
                file: "/usr/lib/libc.so.6".into(),
            });
        let graph = DepGraph::build(&scan);
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, &graph, &[], true).unwrap()).unwrap();
        assert_eq!(json["schema"], 1);
        assert_eq!(json["command"], "cleanup");
        assert_eq!(json["orphans"].as_array().unwrap().len(), 7);
        assert_eq!(json["orphans"][6]["name"], "orphan6");
        assert_eq!(json["orphans"][6]["size_bytes"], 100);
        assert_eq!(json["cache_sizes"]["pacman_cache_bytes"], 11000);
        assert_eq!(json["cache_sizes"]["pacman_cache_reclaimable_bytes"], 0);
        assert_eq!(
            json.pointer("/cache_sizes/aur_cache_bytes"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(json["stale_services_confidence"], "inferred");
        assert_eq!(json["stale_services"][0]["unit"], "pipewire.service");
        assert_eq!(json["stale_services"][0]["files"][0], "/usr/lib/libc.so.6");
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&scan, &graph, &["orphan6".into()], true).unwrap())
                .unwrap();
        assert_eq!(json["orphans"].as_array().unwrap().len(), 6);
    }

    #[test]
    fn a_clean_system_says_so_and_suggests_nothing_destructive() {
        let s = scan(
            vec![pkg(
                "bash",
                SourceId::pacman(),
                InstallReason::Explicit,
                Some(100),
            )],
            CacheSizes {
                pacman_cache_bytes: Some(11_000_000_000),
                pacman_cache_reclaimable_bytes: Some(0),
                paccache: "paccache -rk3".into(),
                ..Default::default()
            },
        );
        let out = render(&s);
        assert!(out.contains("nothing to clean up"), "{out}");
        assert!(out.contains("nothing to reclaim"), "{out}");
        // A cache that frees nothing must not carry a command that frees
        // nothing (design §3 — no misleading numbers, and no busywork).
        assert!(!out.contains("paccache"), "{out}");
        assert!(!out.contains("pacman -Rns"), "{out}");
    }

    /// An orphan is a package installed as a dependency that nothing now
    /// requires. It is listed with its size and points at `why` for review.
    #[test]
    fn packages_with_no_repository_are_named_with_who_shipped_them() {
        let mut scan = scan(Vec::new(), CacheSizes::default());
        let mut from_cachyos = pkg(
            "cachyos-hello",
            SourceId::pacman(),
            InstallReason::Explicit,
            None,
        );
        from_cachyos.foreign = true;
        from_cachyos.signed = true;
        from_cachyos.packager = Some("CachyOS <admin@cachyos.org>".to_string());
        let mut from_aur = pkg(
            "antigravity",
            SourceId::aur(),
            InstallReason::Explicit,
            None,
        );
        from_aur.foreign = true;
        from_aur.signed = false;
        scan.packages = vec![
            from_cachyos,
            from_aur,
            pkg("firefox", SourceId::pacman(), InstallReason::Explicit, None),
        ];

        let out = render(&scan);
        assert!(out.contains("no repository"), "row missing:\n{out}");
        // The packager is the explanation: 1 name is a mystery, "packaged by
        // CachyOS" is an answer.
        assert!(out.contains("packaged by CachyOS"), "{out}");
        assert!(out.contains("cachyos-hello"), "{out}");
        // A package built here is an AUR package, not a stranded one.
        assert!(!out.contains("antigravity"), "AUR package listed:\n{out}");
    }

    #[test]
    fn a_machine_with_all_its_repos_says_none() {
        let scan = scan(Vec::new(), CacheSizes::default());
        let out = render(&scan);
        assert!(out.contains("no repository"), "the row must exist:\n{out}");
        assert!(!out.contains("packaged by"), "nothing to explain:\n{out}");
    }

    #[test]
    fn stale_services_are_inferred_and_session_critical_ones_are_not_suggested() {
        use crate::analyzer::services::{StaleProcess, UnitScope};
        let mut scan = scan(Vec::new(), CacheSizes::default());
        scan.stale_processes = vec![
            StaleProcess {
                pid: 1,
                comm: "pipewire".to_string(),
                unit: Some("pipewire.service".to_string()),
                scope: Some(UnitScope::User),
                file: "/usr/lib/libc.so.6".to_string(),
            },
            StaleProcess {
                pid: 2,
                comm: "Hyprland".to_string(),
                unit: Some("session-9.scope".to_string()),
                scope: Some(UnitScope::User),
                file: "/usr/lib/libc.so.6".to_string(),
            },
        ];
        let out = render(&scan);
        assert!(out.contains("stale services"), "row missing:\n{out}");
        assert!(out.contains("[inferred]"), "label missing:\n{out}");
        assert!(out.contains("pipewire.service"), "{out}");
        // The file is named, which is what `checkservices` cannot tell you.
        assert!(out.contains(" replaced"), "no file named:\n{out}");
        assert!(out.contains("/usr/lib/libc.so.6"), "{out}");
        // The one that would log you out is listed, warned about, and left
        // out of the commands.
        assert!(
            out.contains("log out and back in"),
            "advice missing:\n{out}"
        );
        assert!(
            out.contains("systemctl --user restart pipewire.service"),
            "suggestion missing:\n{out}"
        );
        assert!(
            !out.contains("restart session-9.scope"),
            "a command that logs you out must not be suggested:\n{out}"
        );
        // And it says what it could not see.
        assert!(out.contains("need root to inspect"), "{out}");
    }

    #[test]
    fn config_leftovers_are_listed_with_their_base_and_a_copiable_command() {
        use crate::analyzer::pacfiles::{PacFile, PacFileKind};
        let mut scan = scan(Vec::new(), CacheSizes::default());
        scan.pacfiles = vec![
            PacFile {
                path: "/etc/pacman.conf.pacnew".to_string(),
                kind: PacFileKind::Pacnew,
                modified_secs: Some(200),
            },
            PacFile {
                path: "/etc/locale.gen.pacnew".to_string(),
                kind: PacFileKind::Pacnew,
                modified_secs: Some(100),
            },
        ];
        let graph = DepGraph::build(&scan);
        let out = render_cleanup_with(&scan, &graph, &ascii(), "meld", &[], true);
        assert!(out.contains("config files"), "row missing:\n{out}");
        // Listed by the config they sit next to, not by the leftover's name.
        assert!(out.contains("/etc/pacman.conf "), "base missing:\n{out}");
        assert!(out.contains("pacnew"), "kind missing:\n{out}");
        // Newest first.
        let first = out.find("/etc/pacman.conf").expect("listed");
        let second = out.find("/etc/locale.gen").expect("listed");
        assert!(first < second, "not newest-first:\n{out}");
        // Copiable text, and nothing that merges anything by itself.
        assert!(
            out.contains("sudo DIFFPROG=meld pacdiff"),
            "suggestion missing:\n{out}"
        );
        assert!(!out.contains("--noconfirm"), "{out}");
    }

    #[test]
    fn no_leftovers_still_gets_a_row() {
        let scan = scan(Vec::new(), CacheSizes::default());
        let out = render(&scan);
        assert!(out.contains("stale services"), "row missing:\n{out}");
        assert!(
            out.contains("config files     none"),
            "the row must say none rather than vanish:\n{out}"
        );
        assert!(!out.contains("pacdiff"), "nothing to suggest:\n{out}");
    }

    #[test]
    fn orphans_are_listed_with_sizes_and_a_why_first_suggestion() {
        let s = scan(
            vec![
                pkg(
                    "leftover",
                    SourceId::pacman(),
                    InstallReason::Dependency,
                    Some(2048),
                ),
                pkg("bash", SourceId::pacman(), InstallReason::Explicit, None),
            ],
            CacheSizes::default(),
        );
        let out = render(&s);
        assert!(out.contains("1 finding"), "{out}");
        assert!(out.contains("leftover"), "{out}");
        assert!(out.contains("2.00 KiB"), "size missing:\n{out}");
        assert!(!out.contains("sudo pacman -Rns"), "{out}");
        assert!(out.contains("paclens why"), "why hint missing:\n{out}");
    }

    #[test]
    fn orphan_ignore_applies_to_cli_count_and_advice() {
        let scan = scan(
            vec![pkg(
                "keep-me",
                SourceId::pacman(),
                InstallReason::Dependency,
                Some(2048),
            )],
            CacheSizes::default(),
        );
        let graph = DepGraph::build(&scan);
        let out = render_cleanup_with(&scan, &graph, &ascii(), "", &["keep-me".to_string()], true);
        // Ignored as an orphan; still a package, so the size ranking keeps it.
        assert!(out.contains("orphans          none"), "{out}");
        assert!(!out.contains("paclens why"), "{out}");
    }

    /// The build-cache row and its clean command follow the detected helper,
    /// exactly as the TUI pane does — and vanish entirely without one.
    #[test]
    fn the_build_cache_row_follows_the_helper() {
        let sizes = CacheSizes {
            aur_cache_bytes: Some(9_000_000_000),
            ..Default::default()
        };
        let mut s = scan(Vec::new(), sizes.clone());
        s.aur_helper = HelperChoice::Detected(AurHelper::Yay);
        let out = render(&s);
        assert!(out.contains("yay cache"), "{out}");
        assert!(out.contains("yay -Sc --aur"), "{out}");
        assert!(!out.contains("paru"), "{out}");

        let mut s = scan(Vec::new(), sizes);
        s.aur_helper = HelperChoice::None;
        let out = render(&s);
        assert!(
            !out.contains("yay cache") && !out.contains("paru cache"),
            "{out}"
        );
        assert!(!out.contains("-Sc"), "{out}");
    }

    /// Nothing here may run anything. The report is copiable text, matching
    /// the cleanup screen's deliberate lack of action keys.
    #[test]
    fn every_suggestion_is_text_the_reader_runs() {
        let s = scan(
            vec![pkg(
                "leftover",
                SourceId::pacman(),
                InstallReason::Dependency,
                None,
            )],
            CacheSizes {
                pacman_cache_bytes: Some(1000),
                pacman_cache_reclaimable_bytes: Some(500),
                paccache: "paccache -rk3".into(),
                ..Default::default()
            },
        );
        let out = render(&s);
        assert!(out.contains("  $ "), "{out}");
        assert!(
            !out.contains("--noconfirm"),
            "a suggestion must still prompt:\n{out}"
        );
    }

    /// `--no-color` output carries no ANSI escapes at all — it is what gets
    /// piped into a file or another program.
    #[test]
    fn an_unreadable_cache_total_does_not_hide_what_can_be_freed() {
        let s = scan(
            Vec::new(),
            CacheSizes {
                pacman_cache_reclaimable_bytes: Some(500),
                paccache: "paccache -rk1 && paccache -ruk0".into(),
                ..CacheSizes::default()
            },
        );
        let out = render_cleanup_with(&s, &DepGraph::build(&s), &ascii(), "", &[], false);
        assert!(out.contains("size unknown - 500 B to free"), "{out}");
        assert!(out.contains("paccache -rk1 && paccache -ruk0"), "{out}");
    }

    #[test]
    fn the_default_report_is_one_line_per_finding_with_its_command() {
        let mut scan = scan(
            Vec::new(),
            CacheSizes {
                pacman_cache_bytes: Some(1000),
                pacman_cache_reclaimable_bytes: Some(500),
                paccache: "paccache -rk3".into(),
                ..CacheSizes::default()
            },
        );
        scan.pacfiles = vec![crate::analyzer::PacFile {
            path: "/etc/pacman.conf.pacnew".to_string(),
            kind: crate::analyzer::pacfiles::PacFileKind::Pacnew,
            modified_secs: Some(1),
        }];
        let graph = DepGraph::build(&scan);
        let out = render_cleanup_with(&scan, &graph, &ascii(), "meld", &[], false);
        assert!(out.starts_with("2 to review\n"), "{out}");
        let line = |label: &str| {
            out.lines()
                .find(|l| l.trim_start().starts_with(label))
                .unwrap_or_default()
                .to_string()
        };
        assert!(line("pacman cache").ends_with("paccache -rk3"), "{out}");
        assert!(
            line("config files").ends_with("sudo DIFFPROG=meld pacdiff"),
            "{out}"
        );
        // Clean findings say nothing; the lists wait for --all.
        assert!(!out.contains("orphans"), "{out}");
        assert!(!out.contains("/etc/pacman.conf"), "{out}");
        assert!(out.contains("--all"), "{out}");
    }

    #[test]
    fn the_full_report_ranks_the_largest_packages() {
        let scan = scan(
            vec![
                pkg(
                    "small",
                    SourceId::pacman(),
                    InstallReason::Explicit,
                    Some(10),
                ),
                pkg(
                    "big",
                    SourceId::pacman(),
                    InstallReason::Explicit,
                    Some(5000),
                ),
            ],
            CacheSizes::default(),
        );
        let graph = DepGraph::build(&scan);
        let out = render_cleanup_with(&scan, &graph, &ascii(), "", &[], true);
        let line = out.lines().find(|l| l.contains("big")).expect("listed");
        assert!(line.find("big") < line.find("small"), "{out}");
        assert!(out.contains("installed in all"), "{out}");
    }

    #[test]
    fn no_color_output_is_plain_ascii() {
        let s = scan(
            vec![pkg(
                "leftover",
                SourceId::pacman(),
                InstallReason::Dependency,
                Some(2048),
            )],
            CacheSizes {
                pacman_cache_bytes: Some(1000),
                pacman_cache_reclaimable_bytes: Some(500),
                paccache: "paccache -rk3".into(),
                aur_cache_bytes: Some(50),
            },
        );
        let out = render(&s);
        assert!(!out.contains('\u{1b}'), "ANSI escape in --no-color output");
        assert!(out.is_ascii(), "non-ASCII in --no-color output:\n{out}");
    }
}
