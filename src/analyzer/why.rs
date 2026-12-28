//! The `why` query (design §8): why is this package installed,
//! what happens if it is removed, with a cautious verdict.
//!
//! Pure — reads only the scan and the pre-built graph. Decision recorded in
//! design §13: **zero reverse deps over confirmed data ⇒ `likely safe`
//! regardless of install reason** ('s canonical example shows an
//! explicit leaf as likely safe; §7.3's dependency-only wording lost). When
//! data is incomplete the verdict is `unclear` — never guessed (P2/P3).

use crate::analyzer::DepGraph;
use crate::fuzzy;
use crate::model::{Confidence, InstallReason, ScanResult, SourceId};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    LikelySafe,
    IsADependency,
    Unclear,
}

impl std::fmt::Display for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Verdict::LikelySafe => "likely safe",
            Verdict::IsADependency => "is a dependency",
            Verdict::Unclear => "unclear — check manually",
        })
    }
}

/// The two shapes a `why` answer takes (unified across sources);
/// an unknown name gets a fuzzy suggestion.
// ponytail: one report per call, so the size gap costs nothing; box if a
// Vec<WhyReport> ever appears.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhyReport {
    Found(WhyDetail),
    NotFound {
        package: String,
        suggestion: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WhyDetail {
    pub package: String,
    pub source_id: SourceId,
    /// What this package's source can answer — the renderers read this
    /// instead of recognising source ids (design §13, 2026-09-07).
    pub caps: crate::model::SourceCapabilities,
    /// Flatpak runtime (never true for pacman or flatpak apps).
    pub runtime: bool,
    pub reason: InstallReason,
    /// Direct reverse deps — removing the package breaks these.
    pub required_by: Vec<String>,
    /// Everything transitively above (capped at `max_depth`).
    pub transitive_required_by: Vec<String>,
    /// Hops up to the nearest explicitly installed package (0 = itself).
    pub depth_from_explicit: Option<u32>,
    /// Direct deps that would be orphaned (their only requirer is this).
    pub would_remove: Vec<String>,
    /// Reverse-dep chain as a tree: each root is
    /// a direct requirer, children are *their* requirers, every edge labeled.
    pub tree: Vec<TreeNode>,
    /// Source-specific warnings: AUR PKGBUILD review, VCS
    /// build-snapshot versions. Rendered verbatim by the CLI and the TUI.
    pub caveats: Vec<String>,
    /// The AUR page's comments, where breakage is reported first (#33). A
    /// link only: the comments are on a web page with no API.
    pub comments: Option<String>,
    pub downgrades: Vec<super::cached::Downgrade>,
    /// The commands it installs, for a source with no dependency graph —
    /// where they are most of what there is to say (#18).
    pub commands: Vec<String>,
    /// Its commands that another source installed too, and which runs (#18).
    pub copies: Vec<String>,
    pub verdict: Verdict,
    pub confidence: Confidence,
}

/// One node of the reverse-dependency tree. `confidence` labels the edge from
/// the parent (pacman edges Confirmed, flatpak app → runtime edges Inferred).
/// `truncated` counts children hidden by the branch cap — shown as
/// "… n more", never silently dropped (P3).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TreeNode {
    pub name: String,
    pub confidence: Confidence,
    pub children: Vec<TreeNode>,
    pub truncated: usize,
}

/// Display caps: the tree explains, it does not enumerate — the transitive
/// list already carries the full set.
const TREE_DEPTH: u32 = 3;
const TREE_BRANCH: usize = 5;

/// Build the reverse-dep tree upward from `name`, cycle-safe along each path.
fn reverse_tree(graph: &DepGraph, name: &str, depth: u32, path: &mut Vec<String>) -> Vec<TreeNode> {
    if depth == 0 {
        return Vec::new();
    }
    let requirers = graph.required_by_edges(name);
    let total = requirers.len();
    path.push(name.to_string());
    let mut nodes: Vec<TreeNode> = Vec::new();
    for (r, confidence) in requirers {
        if nodes.len() == TREE_BRANCH {
            break;
        }
        if path.contains(&r) {
            continue; // cycle back-edge
        }
        let children = reverse_tree(graph, &r, depth - 1, path);
        nodes.push(TreeNode {
            name: r,
            confidence,
            children,
            truncated: 0,
        });
    }
    path.pop();
    if total > TREE_BRANCH
        && let Some(last) = nodes.last_mut()
    {
        last.truncated = total - TREE_BRANCH;
    }
    if total > TREE_BRANCH && nodes.is_empty() {
        // Everything was a cycle back-edge; nothing to attach the count to.
        return nodes;
    }
    nodes
}

/// One renderable tree row: the drawing prefix (built from the caller's
/// glyphs), the package name, and the edge confidence. Siblings hidden by the
/// branch cap get a row of their own, "… n more", with no confidence.
pub struct TreeLine {
    pub prefix: String,
    pub name: String,
    pub confidence: Option<Confidence>,
}

/// Flatten a reverse-dep tree into drawable rows. `glyphs` = (branch, last,
/// pipe, blank), so the CLI and the TUI render the exact same structure with
/// their own character sets (P5).
pub fn tree_lines(nodes: &[TreeNode], glyphs: (&str, &str, &str, &str)) -> Vec<TreeLine> {
    let mut out = Vec::new();
    flatten(nodes, "", glyphs, &mut out);
    out
}

fn flatten(nodes: &[TreeNode], indent: &str, g: (&str, &str, &str, &str), out: &mut Vec<TreeLine>) {
    let (branch, last, pipe, blank) = g;
    for (i, node) in nodes.iter().enumerate() {
        // A node followed by a "… n more" row is not the last row drawn.
        let is_last = i + 1 == nodes.len() && node.truncated == 0;
        out.push(TreeLine {
            prefix: format!("{indent}{}", if is_last { last } else { branch }),
            name: node.name.clone(),
            confidence: Some(node.confidence),
        });
        let child_indent = format!("{indent}{}", if is_last { blank } else { pipe });
        flatten(&node.children, &child_indent, g, out);
        if node.truncated > 0 {
            out.push(TreeLine {
                prefix: format!("{indent}{last}"),
                name: format!("… {} more", node.truncated),
                confidence: None,
            });
        }
    }
}

/// AUR-specific warnings. Advisory wording only — never
/// blocks anything.
fn caveats_for(pkg: &crate::model::Package) -> Vec<String> {
    let mut out = Vec::new();
    // A crate installed from a local path or a git checkout has no published
    // version to compare against, so "up to date" is not a claim anyone can
    // make about it — the same shape as an AUR `-git` package.
    if pkg.source_id == SourceId::cargo() {
        if pkg.foreign {
            out.push(
                "installed from a local path or git — no published version to compare against"
                    .to_string(),
            );
        }
        return out;
    }
    if pkg.source_id != SourceId::aur() {
        return out;
    }
    // No generic "review the PKGBUILD" line: the helper shows the diff itself
    // during the update, and a caveat on every AUR package is furniture.
    const VCS: [&str; 5] = ["-git", "-svn", "-hg", "-bzr", "-cvs"];
    if VCS.iter().any(|s| pkg.name.ends_with(s)) {
        out.push(
            "VCS package — the version is a build snapshot; enable scan.aur_devel \
             to check against the upstream HEAD"
                .to_string(),
        );
    }
    out
}

pub fn why(scan: &ScanResult, graph: &DepGraph, name: &str, max_depth: u32) -> WhyReport {
    let Some(pkg) = scan.packages.iter().find(|p| p.name == name) else {
        let suggestion = fuzzy::best_match(name, scan.packages.iter().map(|p| p.name.as_str()))
            .map(|s| s.to_string());
        return WhyReport::NotFound {
            package: name.to_string(),
            suggestion,
        };
    };

    why_package(scan, graph, pkg, max_depth)
}

pub fn why_package(
    scan: &ScanResult,
    graph: &DepGraph,
    pkg: &crate::model::Package,
    max_depth: u32,
) -> WhyReport {
    let name = pkg.name.as_str();
    // What this source can answer decides the shape of the report: an absent
    // capability removes a section, it never prints an empty one and never
    // fabricates it (design §13, 2026-09-07). The AUR is libalpm too, so it
    // answers exactly what pacman does.
    let mut caps = scan.capabilities(&pkg.source_id);
    let edges = graph.required_by_edges(name);
    let required_by: Vec<String> = edges.iter().map(|(n, _)| n.clone()).collect();
    let would_remove: Vec<String> = graph
        .requires(name)
        .into_iter()
        .filter(|dep| {
            // Orphanable: pacman dependency-installed, or a flatpak runtime.
            let dep_orphanable = scan.packages.iter().any(|p| {
                &p.name == dep && (p.install_reason == InstallReason::Dependency || p.runtime)
            });
            dep_orphanable && graph.required_by(dep) == vec![name.to_string()]
        })
        .collect();

    // Conservative verdicts (P2). pacman with an unknown install reason means
    // incomplete data → Unclear (flatpaks always scan as Unknown reason — the
    // graph, not libalpm reasons, decides for them). A verdict resting on
    // graph edges wears the worst edge label; a runtime leaf is still only
    // Inferred-safe because the grouping data itself is inferred.
    let worst_edge = edges
        .iter()
        .map(|(_, c)| *c)
        .max()
        .unwrap_or(Confidence::Confirmed);
    let (verdict, confidence) = if (!caps.dependency_graph && pkg.source_id != SourceId::flatpak())
        || (caps.install_reason && pkg.install_reason == InstallReason::Unknown)
    {
        (Verdict::Unclear, Confidence::Unknown)
    } else if required_by.is_empty() {
        let conf = if pkg.runtime {
            Confidence::Inferred
        } else {
            Confidence::Confirmed
        };
        (Verdict::LikelySafe, conf)
    } else {
        (Verdict::IsADependency, worst_edge)
    };

    if confidence == Confidence::Unknown {
        caps.removal_hint = None;
    }
    WhyReport::Found(WhyDetail {
        package: pkg.name.clone(),
        source_id: pkg.source_id.clone(),
        caps,
        runtime: pkg.runtime,
        caveats: caveats_for(pkg),
        comments: (pkg.source_id == SourceId::aur())
            .then(|| format!("https://aur.archlinux.org/packages/{}#comments", pkg.name)),
        downgrades: Vec::new(),
        commands: if caps.dependency_graph {
            Vec::new()
        } else {
            pkg.provides.clone()
        },
        copies: crate::analyzer::shadows::for_package(&scan.shadows, pkg),
        reason: pkg.install_reason,
        transitive_required_by: graph.transitive_required_by(name, max_depth),
        depth_from_explicit: graph.depth_from_explicit(scan, name),
        tree: reverse_tree(graph, name, TREE_DEPTH.min(max_depth), &mut Vec::new()),
        required_by,
        would_remove,
        verdict,
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CacheSizes, Package, SCHEMA_VERSION};
    use chrono::Utc;

    fn pkg(name: &str, reason: InstallReason, depends: &[&str], provides: &[&str]) -> Package {
        Package {
            installation: None,
            flatpak_ref: None,
            repo_version: None,
            scope: None,
            name: name.to_string(),
            version: "1".to_string(),
            source_id: SourceId::pacman(),
            install_reason: reason,
            size_bytes: None,
            description: None,
            depends_on: depends.iter().map(|d| d.to_string()).collect(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: provides.iter().map(|p| p.to_string()).collect(),
            runtime: false,
            foreign: false,
            signed: true,
            packager: None,
        }
    }

    /// firefox(E)→{glibc, onlyffdep}; bash(E, provides sh)→readline(D)→glibc(D);
    /// scripter(D)→virtual sh; onlyffdep(D) required only by firefox;
    /// mystery(?) reason unknown; flatpak app → runtime, plus an unused
    /// runtime leaf.
    fn scan() -> ScanResult {
        let mut app = pkg(
            "org.gnome.Calculator",
            InstallReason::Unknown,
            &["org.gnome.Platform"],
            &[],
        );
        app.source_id = SourceId::flatpak();
        let mut runtime = pkg("org.gnome.Platform", InstallReason::Unknown, &[], &[]);
        runtime.source_id = SourceId::flatpak();
        runtime.runtime = true;
        let mut unused_runtime = pkg("org.kde.Platform", InstallReason::Unknown, &[], &[]);
        unused_runtime.source_id = SourceId::flatpak();
        unused_runtime.runtime = true;
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: vec![
                crate::model::Source {
                    id: SourceId::pacman(),
                    kind: crate::model::SourceKind::Pacman,
                    available: true,
                    last_scanned: None,
                    accurate_updates: true,
                    scan_error: None,
                },
                crate::model::Source {
                    id: SourceId::aur(),
                    kind: crate::model::SourceKind::Aur,
                    available: true,
                    last_scanned: None,
                    accurate_updates: true,
                    scan_error: None,
                },
                crate::model::Source {
                    id: SourceId::flatpak(),
                    kind: crate::model::SourceKind::Flatpak,
                    available: true,
                    last_scanned: None,
                    accurate_updates: true,
                    scan_error: None,
                },
            ],
            packages: vec![
                pkg(
                    "firefox",
                    InstallReason::Explicit,
                    &["glibc", "onlyffdep"],
                    &[],
                ),
                pkg("bash", InstallReason::Explicit, &["readline"], &["sh"]),
                pkg("readline", InstallReason::Dependency, &["glibc"], &[]),
                pkg("glibc", InstallReason::Dependency, &[], &[]),
                pkg("onlyffdep", InstallReason::Dependency, &[], &[]),
                pkg("scripter", InstallReason::Dependency, &["sh"], &[]),
                pkg("mystery", InstallReason::Unknown, &[], &[]),
                app,
                runtime,
                unused_runtime,
            ],
            updates: Vec::new(),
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

    fn report(name: &str) -> WhyReport {
        let s = scan();
        let g = DepGraph::build(&s);
        why(&s, &g, name, 20)
    }

    fn detail(name: &str) -> WhyDetail {
        match report(name) {
            WhyReport::Found(p) => p,
            other => panic!("expected found report, got {other:?}"),
        }
    }

    #[test]
    fn a_source_the_scan_does_not_list_gets_a_report_that_claims_nothing() {
        // The capability lookup's fallback, pinned: a package whose source
        // has no row claims nothing rather than being read as alpm-shaped.
        let mut scan = scan();
        scan.sources.clear();
        let graph = DepGraph::build(&scan);
        match why(&scan, &graph, "firefox", 10) {
            WhyReport::Found(p) => {
                assert!(!p.caps.install_reason);
                assert!(!p.caps.dependency_graph);
                assert_eq!(p.caps.removal_hint, None);
                assert!(
                    p.required_by.is_empty(),
                    "no dependency data means no dependents to claim"
                );
            }
            other => panic!("expected a report, got {other:?}"),
        }
    }

    #[test]
    fn explicit_leaf_is_likely_safe_and_confirmed() {
        let p = detail("firefox");
        assert_eq!(p.reason, InstallReason::Explicit);
        assert!(p.required_by.is_empty());
        assert_eq!(p.verdict, Verdict::LikelySafe);
        assert_eq!(p.confidence, Confidence::Confirmed);
        assert_eq!(p.depth_from_explicit, Some(0));
        // Removing firefox orphans onlyffdep (its only requirer) but NOT
        // glibc (readline also needs it).
        assert_eq!(p.would_remove, vec!["onlyffdep"]);
    }

    #[test]
    fn required_package_is_a_dependency_with_breakage_list() {
        let p = detail("glibc");
        assert_eq!(p.verdict, Verdict::IsADependency);
        assert_eq!(p.required_by, vec!["firefox", "readline"]);
        assert!(
            p.transitive_required_by.contains(&"bash".to_string()),
            "transitive misses bash: {:?}",
            p.transitive_required_by
        );
        assert_eq!(p.depth_from_explicit, Some(1));
    }

    #[test]
    fn virtual_provider_sees_its_consumer() {
        // scripter depends on virtual "sh" → bash must list it.
        let p = detail("bash");
        assert_eq!(p.required_by, vec!["scripter"]);
        assert_eq!(p.verdict, Verdict::IsADependency);
    }

    #[test]
    fn unknown_install_reason_is_unclear_and_unknown() {
        let p = detail("mystery");
        assert_eq!(p.verdict, Verdict::Unclear);
        assert_eq!(p.confidence, Confidence::Unknown);
    }

    #[test]
    fn orphaned_dependency_is_likely_safe() {
        // scripter: dependency-installed, nothing requires it.
        let p = detail("scripter");
        assert_eq!(p.reason, InstallReason::Dependency);
        assert_eq!(p.verdict, Verdict::LikelySafe);
    }

    // --- flatpak relationship model ---
    #[test]
    fn flatpak_app_is_a_confirmed_safe_leaf_that_orphans_its_runtime() {
        let p = detail("org.gnome.Calculator");
        assert_eq!(p.source_id, SourceId::flatpak());
        assert!(!p.runtime);
        assert!(p.required_by.is_empty());
        assert_eq!(p.verdict, Verdict::LikelySafe);
        assert_eq!(p.confidence, Confidence::Confirmed);
        // Its runtime's only user is this app → would be left unused.
        assert_eq!(p.would_remove, vec!["org.gnome.Platform"]);
    }

    #[test]
    fn used_runtime_is_a_dependency_with_inferred_confidence() {
        let p = detail("org.gnome.Platform");
        assert!(p.runtime);
        assert_eq!(p.required_by, vec!["org.gnome.Calculator"]);
        assert_eq!(p.verdict, Verdict::IsADependency);
        assert_eq!(p.confidence, Confidence::Inferred, "worst edge label wins");
        // The tree wears the same inferred edge label.
        assert_eq!(p.tree.len(), 1);
        assert_eq!(p.tree[0].name, "org.gnome.Calculator");
        assert_eq!(p.tree[0].confidence, Confidence::Inferred);
    }

    #[test]
    fn unused_runtime_is_only_inferred_safe() {
        // The grouping data is inferred, so "nothing uses it" is too.
        let p = detail("org.kde.Platform");
        assert_eq!(p.verdict, Verdict::LikelySafe);
        assert_eq!(p.confidence, Confidence::Inferred);
    }

    #[test]
    fn flatpak_unknown_reason_never_triggers_unclear() {
        // Flatpaks always scan with an Unknown install reason; the pacman
        // Unclear rule must not fire for them.
        assert_ne!(detail("org.gnome.Calculator").verdict, Verdict::Unclear);
        assert_ne!(detail("org.gnome.Platform").verdict, Verdict::Unclear);
    }

    #[test]
    fn unknown_package_suggests_the_closest_name() {
        match report("firefx") {
            WhyReport::NotFound {
                package,
                suggestion,
            } => {
                assert_eq!(package, "firefx");
                assert_eq!(suggestion.as_deref(), Some("firefox"));
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn hopeless_query_has_no_suggestion() {
        match report("qqqqqqqq") {
            WhyReport::NotFound { suggestion, .. } => assert_eq!(suggestion, None),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    // --- AUR caveats ---
    #[test]
    fn aur_packages_follow_alpm_rules_without_a_generic_caveat() {
        let mut s = scan();
        let mut foreign = pkg("timr-bin", InstallReason::Explicit, &[], &[]);
        foreign.source_id = SourceId::aur();
        s.packages.push(foreign);
        let g = DepGraph::build(&s);
        let WhyReport::Found(d) = why(&s, &g, "timr-bin", 20) else {
            panic!("expected found")
        };
        // The helper shows the PKGBUILD diff itself; no caveat repeats that.
        assert!(d.caveats.is_empty(), "{:?}", d.caveats);
        assert_eq!(d.verdict, Verdict::LikelySafe); // alpm leaf rules apply
    }

    #[test]
    fn vcs_aur_packages_get_the_snapshot_caveat() {
        let mut s = scan();
        let mut foreign = pkg("paclens-git", InstallReason::Explicit, &[], &[]);
        foreign.source_id = SourceId::aur();
        s.packages.push(foreign);
        let g = DepGraph::build(&s);
        let WhyReport::Found(d) = why(&s, &g, "paclens-git", 20) else {
            panic!("expected found")
        };
        assert_eq!(d.caveats.len(), 1);
        assert!(d.caveats[0].contains("build snapshot"), "{:?}", d.caveats);
    }

    #[test]
    fn aur_unknown_reason_is_unclear_like_pacman() {
        let mut s = scan();
        let mut foreign = pkg("weird-bin", InstallReason::Unknown, &[], &[]);
        foreign.source_id = SourceId::aur();
        s.packages.push(foreign);
        let g = DepGraph::build(&s);
        let WhyReport::Found(d) = why(&s, &g, "weird-bin", 20) else {
            panic!("expected found")
        };
        assert_eq!(d.verdict, Verdict::Unclear);
    }

    #[test]
    fn pacman_and_flatpak_have_no_caveats() {
        let p = detail("firefox");
        assert!(p.caveats.is_empty());
        assert!(detail("org.gnome.Calculator").caveats.is_empty());
    }

    // --- reverse-dep tree ---
    #[test]
    fn tree_nests_requirers_with_confirmed_edges() {
        let p = detail("glibc");
        // Direct requirers as roots (sorted): firefox, readline.
        let names: Vec<&str> = p.tree.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["firefox", "readline"]);
        // readline is required by bash → nested child.
        let readline = &p.tree[1];
        assert_eq!(readline.children.len(), 1);
        assert_eq!(readline.children[0].name, "bash");
        assert!(p.tree.iter().all(|n| n.confidence == Confidence::Confirmed));
    }

    #[test]
    fn tree_is_empty_for_a_leaf() {
        assert!(detail("firefox").tree.is_empty());
    }

    #[test]
    fn tree_survives_cycles() {
        let mut s = scan();
        s.packages
            .push(pkg("a", InstallReason::Dependency, &["b"], &[]));
        s.packages
            .push(pkg("b", InstallReason::Dependency, &["a"], &[]));
        let g = DepGraph::build(&s);
        let report = why(&s, &g, "a", 20);
        let WhyReport::Found(p) = report else {
            panic!("expected found")
        };
        // b requires a; a requires b would loop — cut as a back-edge.
        assert_eq!(p.tree.len(), 1);
        assert_eq!(p.tree[0].name, "b");
        assert!(p.tree[0].children.is_empty());
    }

    #[test]
    fn tree_caps_branches_and_reports_the_hidden_count() {
        let mut s = scan();
        for i in 0..8 {
            s.packages.push(pkg(
                &format!("user{i}"),
                InstallReason::Explicit,
                &["glibc"],
                &[],
            ));
        }
        let g = DepGraph::build(&s);
        let WhyReport::Found(p) = why(&s, &g, "glibc", 20) else {
            panic!("expected found")
        };
        assert_eq!(p.tree.len(), 5, "branch cap");
        let hidden: usize = p.tree.iter().map(|n| n.truncated).sum();
        // 10 requirers total (firefox, readline + 8 users) → 5 hidden.
        assert_eq!(hidden, 5);
    }

    #[test]
    fn hidden_siblings_get_a_row_of_their_own() {
        // "… n more" sat at the end of the last shown name and read as that
        // package's own count. It is the siblings' row, drawn as one.
        let tree = vec![TreeNode {
            name: "a".to_string(),
            confidence: Confidence::Confirmed,
            children: Vec::new(),
            truncated: 3,
        }];
        let rows = tree_lines(&tree, ("|- ", "`- ", "|  ", "   "));
        let drawn: Vec<String> = rows
            .iter()
            .map(|r| format!("{}{}", r.prefix, r.name))
            .collect();
        assert_eq!(drawn, vec!["|- a", "`- … 3 more"]);
        assert!(rows[1].confidence.is_none(), "a count is not a link");
    }

    #[test]
    fn tree_lines_flatten_with_correct_prefixes() {
        let p = detail("glibc");
        let rows = tree_lines(&p.tree, ("|- ", "`- ", "|  ", "   "));
        let drawn: Vec<String> = rows
            .iter()
            .map(|r| format!("{}{}", r.prefix, r.name))
            .collect();
        assert_eq!(
            drawn,
            vec![
                "|- firefox",
                "`- readline",
                "   `- bash",
                "      `- scripter"
            ]
        );
    }

    #[test]
    fn verdict_labels_render_for_the_ui() {
        assert_eq!(Verdict::LikelySafe.to_string(), "likely safe");
        assert_eq!(Verdict::IsADependency.to_string(), "is a dependency");
        assert_eq!(Verdict::Unclear.to_string(), "unclear — check manually");
    }
    #[test]
    fn graphless_inventory_cannot_prove_safety() {
        use crate::model::SourceKind::*;
        for kind in [Brew, Cargo, Rustup, Fwupd, Npm, GoBin, Uv, Pipx] {
            let mut s = scan();
            s.sources[0].kind = kind;
            let WhyReport::Found(d) = why(&s, &DepGraph::build(&s), "scripter", 20) else {
                panic!()
            };
            assert_eq!(
                (d.verdict, d.confidence),
                (Verdict::Unclear, Confidence::Unknown)
            );
        }
    }
    #[test]
    fn an_unread_cache_is_a_caveat_and_an_empty_one_is_not() {
        let mut s = scan();
        s.repo_arch.accepted = vec!["x86_64".into()];
        for files in [None, Some(vec![])] {
            let unread = files.is_none();
            s.cached_archives = files;
            let mut report = why(&s, &DepGraph::build(&s), "glibc", 20);
            crate::analyzer::cached::annotate(&mut report, &s, &[], None);
            let WhyReport::Found(d) = report else {
                panic!()
            };
            assert!(d.downgrades.is_empty());
            let said = d
                .caveats
                .iter()
                .any(|c| c.contains("inventory unavailable"));
            assert_eq!(said, unread, "{:?}", d.caveats);
        }
    }

    #[test]
    fn cached_versions_are_ordered_and_previous_is_evidence_based() {
        let mut s = scan();
        let p = s.packages.iter_mut().find(|p| p.name == "glibc").unwrap();
        p.version = "12-1".into();
        s.cached_archives = Some(
            ["9", "10", "13", "12"]
                .map(|v| format!("glibc-{v}-1-any.pkg.tar.zst"))
                .to_vec(),
        );
        s.cached_archives
            .as_mut()
            .unwrap()
            .push("glibc-9-1-any.pkg.tar.zst.sig".into());
        let mut report = why(&s, &DepGraph::build(&s), "glibc", 20);
        let log = crate::analyzer::history::parse(
            "[2026-10-16T11:37:20+0530] [ALPM] transaction started\n[2026-10-16T11:37:21+0530] [ALPM] upgraded glibc (9-1 -> 12-1)\n[2026-10-16T11:37:22+0530] [ALPM] transaction completed\n",
        );
        crate::analyzer::cached::annotate(&mut report, &s, &log, Some("doas"));
        let WhyReport::Found(d) = report else {
            panic!()
        };
        assert_eq!(d.downgrades.len(), 2);
        assert_eq!(d.downgrades[0].version, "10-1");
        assert!(!d.downgrades[0].previous);
        assert!(d.downgrades[1].previous);
        assert!(d.downgrades[1].signature_present);
        assert!(!d.downgrades[0].signature_present);
        assert_eq!(
            d.downgrades[1].command,
            "doas pacman -U /var/cache/pacman/pkg/glibc-9-1-any.pkg.tar.zst"
        );
        let warnings = d.caveats.join(" ");
        for word in [
            "IgnorePkg",
            "-Syu",
            "Dependents at risk",
            "conflict",
            "refuse",
            "ask",
        ] {
            assert!(warnings.contains(word), "{warnings}");
        }
    }
}
