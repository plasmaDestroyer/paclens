use std::collections::{HashMap, HashSet, VecDeque};

use crate::model::{
    Confidence, DependencyEdge, EdgeKind, InstallReason, Package, ScanResult, SourceId,
};

pub(crate) fn has_dep_graph(scan: &ScanResult, source_id: &SourceId) -> bool {
    scan.capabilities(source_id).dependency_graph
}

#[derive(Default)]
pub struct DepGraph {
    nodes: Vec<Node>,
    index: HashMap<String, usize>,
}

/// One package. Edges point at positions in `DepGraph::nodes`.
struct Node {
    name: String,
    requires: Vec<usize>,
    required_by: Vec<(usize, DependencyEdge)>,
}

impl DepGraph {
    pub fn build(scan: &ScanResult) -> Self {
        // Several packages can provide one virtual name; pacman's Required By
        // says which of them the dependency holds on to.
        let mut alias: HashMap<&str, Vec<&Package>> = HashMap::new();
        for pkg in &scan.packages {
            if !has_dep_graph(scan, &pkg.source_id) {
                continue;
            }
            for provided in &pkg.provides {
                alias.entry(provided.as_str()).or_default().push(pkg);
            }
        }
        // An installed name beats an alias, unless pacman says that version
        // does not satisfy the dependency.
        let installed: HashSet<&str> = scan.packages.iter().map(|p| p.name.as_str()).collect();
        let holds: HashSet<(&str, &str)> = scan
            .packages
            .iter()
            .filter(|p| has_dep_graph(scan, &p.source_id))
            .flat_map(|p| {
                p.required_by
                    .iter()
                    .map(|by| (p.name.as_str(), by.as_str()))
            })
            .collect();

        let mut dep_graph = DepGraph::default();
        for pkg in &scan.packages {
            let from = dep_graph.get_or_insert(&pkg.name);
            let alpm = has_dep_graph(scan, &pkg.source_id);
            for dep in &pkg.depends_on {
                let mut targets = vec![dep.as_str()];
                let mut confidence = Confidence::Confirmed;
                if alpm
                    && !holds.contains(&(dep.as_str(), pkg.name.as_str()))
                    && let Some(providers) = alias.get(dep.as_str())
                {
                    let held: Vec<&str> = providers
                        .iter()
                        .map(|p| p.name.as_str())
                        .filter(|name| holds.contains(&(name, pkg.name.as_str())))
                        .collect();
                    if !held.is_empty() {
                        targets = held;
                    } else if !installed.contains(dep.as_str()) {
                        // pacman names none of them: which one is a guess.
                        targets = providers.iter().map(|p| p.name.as_str()).take(1).collect();
                        confidence = Confidence::Unknown;
                    }
                }
                let edge = if alpm {
                    DependencyEdge {
                        kind: EdgeKind::Real,
                        confidence,
                    }
                } else {
                    // The edge is our derivation from the runtime column, so never Confirmed.
                    DependencyEdge {
                        kind: EdgeKind::Inferred,
                        confidence: Confidence::Inferred,
                    }
                };
                for target in targets {
                    let to = dep_graph.get_or_insert(target);
                    dep_graph.nodes[from].requires.push(to);
                    dep_graph.nodes[to].required_by.push((from, edge));
                }
            }
        }
        dep_graph
    }

    fn get_or_insert(&mut self, name: &str) -> usize {
        if let Some(&idx) = self.index.get(name) {
            idx
        } else {
            let idx = self.nodes.len();
            self.nodes.push(Node {
                name: name.to_string(),
                requires: Vec::new(),
                required_by: Vec::new(),
            });
            self.index.insert(name.to_string(), idx);
            idx
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }

    pub fn requires(&self, name: &str) -> Vec<String> {
        self.names(name, |node| node.requires.clone())
    }

    pub fn required_by(&self, name: &str) -> Vec<String> {
        self.names(name, |node| {
            node.required_by.iter().map(|(parent, _)| *parent).collect()
        })
    }

    /// On duplicate edges the worst confidence wins.
    pub fn required_by_edges(&self, name: &str) -> Vec<(String, Confidence)> {
        let Some(&idx) = self.index.get(name) else {
            return Vec::new();
        };
        let mut best: HashMap<String, Confidence> = HashMap::new();
        for (parent, edge) in &self.nodes[idx].required_by {
            let parent = self.nodes[*parent].name.clone();
            let conf = edge.confidence;
            best.entry(parent)
                .and_modify(|c| *c = (*c).max(conf))
                .or_insert(conf);
        }
        let mut out: Vec<(String, Confidence)> = best.into_iter().collect();
        out.sort();
        out
    }

    fn names(&self, name: &str, of: impl Fn(&Node) -> Vec<usize>) -> Vec<String> {
        let Some(&idx) = self.index.get(name) else {
            return Vec::new();
        };
        let mut out: Vec<String> = of(&self.nodes[idx])
            .into_iter()
            .map(|n| self.nodes[n].name.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Breadth first, so a longer way to a package never hides what lies behind it.
    pub fn transitive_required_by(&self, name: &str, max_depth: u32) -> Vec<String> {
        let Some(&start) = self.index.get(name) else {
            return Vec::new();
        };
        let mut seen: HashSet<usize> = HashSet::new();
        let mut queue = VecDeque::from([(start, 0)]);
        while let Some((node, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            for &(parent, _) in &self.nodes[node].required_by {
                if parent != start && seen.insert(parent) {
                    queue.push_back((parent, depth + 1));
                }
            }
        }
        let mut out: Vec<String> = seen
            .into_iter()
            .map(|n| self.nodes[n].name.clone())
            .collect();
        out.sort();
        out
    }

    pub fn depth_from_explicit(&self, scan: &ScanResult, name: &str) -> Option<u32> {
        let is_explicit = |n: &str| {
            scan.packages
                .iter()
                .any(|p| p.name == n && p.install_reason == InstallReason::Explicit)
        };
        if is_explicit(name) {
            return Some(0);
        }
        let &start = self.index.get(name)?;
        let mut seen = HashSet::from([start]);
        let mut frontier = vec![start];
        let mut depth = 0u32;
        while !frontier.is_empty() {
            depth += 1;
            let mut next = Vec::new();
            for node in frontier {
                for &(parent, _) in &self.nodes[node].required_by {
                    if !seen.insert(parent) {
                        continue;
                    }
                    if is_explicit(&self.nodes[parent].name) {
                        return Some(depth);
                    }
                    next.push(parent);
                }
            }
            frontier = next;
        }
        None
    }

    /// Matched by name: a runtime name any app uses counts as used for every branch.
    pub fn unused_runtimes<'a>(&self, scan: &'a ScanResult) -> Vec<&'a Package> {
        scan.packages
            .iter()
            .filter(|p| p.runtime && self.required_by(&p.name).is_empty())
            .collect()
    }

    /// `(own, inclusive)` in scan order. Inclusive is an estimate per root: never add them up.
    /// The graph keys by name, so an ambiguous name gets no inclusive size.
    pub fn sizes(&self, scan: &ScanResult) -> Vec<(Option<u64>, Option<u64>)> {
        let mut unique = HashMap::new();
        for p in &scan.packages {
            unique
                .entry(p.name.as_str())
                .and_modify(|v| *v = None)
                .or_insert(Some(p));
        }
        // With several providers of a virtual name, which one its users need is unknown.
        let mut providers = HashMap::<&str, HashSet<&str>>::new();
        for p in scan
            .packages
            .iter()
            .filter(|p| has_dep_graph(scan, &p.source_id))
        {
            for alias in &p.provides {
                if !unique.contains_key(alias.as_str()) {
                    providers.entry(alias).or_default().insert(&p.name);
                }
            }
        }
        let uncertain: HashSet<&str> = scan
            .packages
            .iter()
            .flat_map(|p| &p.depends_on)
            .filter_map(|name| providers.get(name.as_str()))
            .filter(|names| names.len() > 1)
            .flatten()
            .copied()
            .collect();
        let inclusive = |root: &Package| -> Option<u64> {
            if !has_dep_graph(scan, &root.source_id) && root.source_id != SourceId::flatpak() {
                return None;
            }
            unique.get(root.name.as_str()).copied().flatten()?;
            let mut total = root.size_bytes?;
            let mut removed = HashSet::from([root.name.clone()]);
            let mut todo = self.requires(&root.name);
            while let Some(name) = todo.pop() {
                if removed.contains(&name) {
                    continue;
                }
                let dep = unique.get(name.as_str()).copied().flatten()?;
                if !(dep.runtime || dep.install_reason == InstallReason::Dependency) {
                    continue;
                }
                if uncertain.contains(name.as_str()) {
                    return None;
                }
                // A shared child is revisited when its last parent joins.
                if self.required_by(&name).iter().all(|n| removed.contains(n)) {
                    if dep.required_by.iter().any(|user| !removed.contains(user)) {
                        return None;
                    }
                    total = total.checked_add(dep.size_bytes?)?;
                    todo.extend(self.requires(&name));
                    removed.insert(name);
                }
            }
            Some(total)
        };
        scan.packages
            .iter()
            .map(|p| (p.size_bytes, inclusive(p)))
            .collect()
    }

    pub fn orphans(&self, scan: &ScanResult) -> Vec<String> {
        let mut out: Vec<String> = scan
            .packages
            .iter()
            .filter(|p| {
                scan.capabilities(&p.source_id).orphans
                    && p.install_reason == InstallReason::Dependency
                    && self.required_by(&p.name).is_empty()
            })
            .map(|p| p.name.clone())
            .collect();
        out.sort();
        out
    }

    /// An orphan that an installed package lists as optional is left out: that may be its use.
    pub fn build_only(
        scan: &ScanResult,
        orphans: &[String],
    ) -> std::collections::BTreeMap<String, Vec<String>> {
        let mut out = std::collections::BTreeMap::new();
        let optional: std::collections::HashSet<&str> = scan
            .packages
            .iter()
            .flat_map(|p| &p.optional_deps)
            .filter_map(|dep| dep.split([':', '<', '>', '=']).next())
            .map(str::trim)
            .collect();
        for p in &scan.packages {
            if !orphans.contains(&p.name) || optional.contains(p.name.as_str()) {
                continue;
            }
            let gives = |dep: &String| {
                *dep == p.name
                    || p.provides
                        .iter()
                        .any(|v| v.split('=').next() == Some(dep.as_str()))
            };
            let built: Vec<String> = scan
                .build_deps
                .iter()
                .filter(|(_, deps)| deps.iter().any(gives))
                .map(|(aur, _)| aur.clone())
                .collect();
            if !built.is_empty() {
                out.insert(p.name.clone(), built);
            }
        }
        out
    }

    pub fn orphans_ignoring(&self, scan: &ScanResult, ignore: &[String]) -> Vec<String> {
        self.orphans(scan)
            .into_iter()
            .filter(|name| !ignore.contains(name))
            .collect()
    }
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

    fn scan() -> ScanResult {
        let mut app = pkg(
            "org.x.App",
            InstallReason::Unknown,
            &["org.gnome.Platform"],
            &[],
        );
        app.source_id = SourceId::flatpak();
        let mut runtime = pkg("org.gnome.Platform", InstallReason::Unknown, &[], &[]);
        runtime.source_id = SourceId::flatpak();
        runtime.runtime = true;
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
                pkg("firefox", InstallReason::Explicit, &["glibc"], &[]),
                pkg("bash", InstallReason::Explicit, &["readline"], &["sh"]),
                pkg("readline", InstallReason::Dependency, &["glibc"], &[]),
                pkg("glibc", InstallReason::Dependency, &[], &[]),
                pkg("scripter", InstallReason::Dependency, &["sh"], &[]),
                pkg("leafdep", InstallReason::Dependency, &[], &[]),
                app,
                runtime,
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

    fn graph() -> (ScanResult, DepGraph) {
        let s = scan();
        let g = DepGraph::build(&s);
        (s, g)
    }

    #[test]
    fn builds_nodes_for_both_sources() {
        let (_, g) = graph();
        assert!(g.contains("firefox"));
        assert!(g.contains("glibc"));
        assert!(g.contains("org.x.App"), "flatpak apps join in v0.1.3");
        assert!(g.contains("org.gnome.Platform"));
    }

    #[test]
    fn flatpak_app_groups_onto_its_runtime_as_inferred() {
        let (_, g) = graph();
        assert_eq!(g.requires("org.x.App"), vec!["org.gnome.Platform"]);
        assert_eq!(
            g.required_by_edges("org.gnome.Platform"),
            vec![("org.x.App".to_string(), Confidence::Inferred)]
        );
    }

    #[test]
    fn pacman_reverse_edges_are_confirmed() {
        let (_, g) = graph();
        assert_eq!(
            g.required_by_edges("readline"),
            vec![("bash".to_string(), Confidence::Confirmed)]
        );
        assert!(g.required_by_edges("nope").is_empty());
    }

    #[test]
    fn forward_and_reverse_queries_agree() {
        let (_, g) = graph();
        assert_eq!(g.requires("firefox"), vec!["glibc"]);
        assert_eq!(g.requires("bash"), vec!["readline"]);
        let mut rdeps = g.required_by("glibc");
        rdeps.retain(|n| n != "scripter");
        assert_eq!(rdeps, vec!["firefox", "readline"]);
        assert_eq!(g.required_by("readline"), vec!["bash"]);
    }

    #[test]
    fn virtual_dep_resolves_to_the_real_provider() {
        let (_, g) = graph();
        assert_eq!(g.requires("scripter"), vec!["bash"]);
        assert!(g.required_by("bash").contains(&"scripter".to_string()));
        assert!(!g.contains("sh"), "no node for the resolved virtual name");
    }

    #[test]
    fn pacman_says_which_provider_a_virtual_dep_holds() {
        let mut s = scan();
        let mut jre = pkg("jre17", InstallReason::Dependency, &[], &["java"]);
        jre.required_by = vec!["app".into()];
        s.packages.extend([
            pkg("jre8", InstallReason::Dependency, &[], &["java"]),
            jre,
            pkg("app", InstallReason::Explicit, &["java"], &[]),
        ]);
        let g = DepGraph::build(&s);
        assert_eq!(g.required_by("jre17"), ["app"]);
        assert!(g.required_by("jre8").is_empty());
    }

    #[test]
    fn installed_name_is_never_shadowed_by_an_alias() {
        let mut s = scan();
        s.packages
            .push(pkg("sh", InstallReason::Dependency, &[], &[]));
        s.packages
            .push(pkg("caller", InstallReason::Explicit, &["sh"], &[]));
        let g = DepGraph::build(&s);
        assert_eq!(g.requires("caller"), vec!["sh"]);
    }

    #[test]
    fn transitive_required_by_walks_up_and_respects_depth() {
        let (_, g) = graph();
        let full = g.transitive_required_by("glibc", 20);
        assert!(full.contains(&"firefox".to_string()));
        assert!(full.contains(&"readline".to_string()));
        assert!(full.contains(&"bash".to_string()));
        let shallow = g.transitive_required_by("glibc", 1);
        assert!(shallow.contains(&"firefox".to_string()));
        assert!(!shallow.contains(&"bash".to_string()));
    }

    #[test]
    fn a_longer_way_never_hides_what_a_shorter_one_reaches() {
        let mut s = scan();
        let dep = |name, deps: &[&str]| pkg(name, InstallReason::Dependency, deps, &[]);
        for order in [["base", "mid"], ["mid", "base"]] {
            s.packages = vec![
                dep("base", &[]),
                dep("mid", &["base"]),
                dep("top", &order),
                dep("far", &["top"]),
            ];
            let up = DepGraph::build(&s).transitive_required_by("base", 2);
            assert_eq!(up, ["far", "mid", "top"]);
        }
    }

    #[test]
    fn transitive_required_by_survives_cycles() {
        let mut s = scan();
        s.packages
            .push(pkg("a", InstallReason::Dependency, &["b"], &[]));
        s.packages
            .push(pkg("b", InstallReason::Dependency, &["a"], &[]));
        let g = DepGraph::build(&s);
        let up = g.transitive_required_by("a", 20);
        assert_eq!(up, vec!["b"]);
    }

    #[test]
    fn depth_from_explicit_counts_hops() {
        let (s, g) = graph();
        assert_eq!(g.depth_from_explicit(&s, "firefox"), Some(0));
        assert_eq!(g.depth_from_explicit(&s, "readline"), Some(1));
        assert_eq!(g.depth_from_explicit(&s, "glibc"), Some(1));
        assert_eq!(g.depth_from_explicit(&s, "leafdep"), None);
    }

    #[test]
    fn orphans_are_dependency_installed_with_no_requirers() {
        let (s, g) = graph();
        assert_eq!(g.orphans(&s), vec!["leafdep", "scripter"]);
        assert_eq!(
            g.orphans_ignoring(&s, &["leafdep".to_string()]),
            vec!["scripter"]
        );
    }

    #[test]
    fn build_only_names_the_aur_packages_and_skips_live_dependencies() {
        let mut s = scan();
        // `readline` is a build dependency too, but bash needs it.
        s.build_deps.insert(
            "some-git".into(),
            vec!["leafdep".into(), "readline".into(), "absent".into()],
        );
        s.build_deps.insert("other".into(), vec!["leafdep".into()]);
        let g = DepGraph::build(&s);
        let orphans = g.orphans(&s);
        let built = DepGraph::build_only(&s, &orphans);
        assert_eq!(built.len(), 1, "{built:?}");
        assert_eq!(built["leafdep"], ["other", "some-git"]);
        let mut wanted = s.clone();
        for p in &mut wanted.packages {
            if p.name == "bash" {
                p.optional_deps = vec!["leafdep: extra features".into()];
            }
        }
        assert!(DepGraph::build_only(&wanted, &orphans).is_empty());
        for p in &mut s.packages {
            if p.name == "leafdep" {
                p.provides = vec!["virtual-tool=2".into()];
            }
        }
        s.build_deps = [("x".to_string(), vec!["virtual-tool".to_string()])].into();
        assert_eq!(DepGraph::build_only(&s, &orphans)["leafdep"], ["x"]);
    }

    #[test]
    fn unused_runtimes_are_runtime_flagged_with_no_users() {
        let mut s = scan();
        let mut spare = pkg("org.kde.Platform", InstallReason::Unknown, &[], &[]);
        spare.source_id = SourceId::flatpak();
        spare.runtime = true;
        s.packages.push(spare);
        let g = DepGraph::build(&s);
        let unused: Vec<&str> = g
            .unused_runtimes(&s)
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(unused, vec!["org.kde.Platform"]);
    }

    #[test]
    fn unknown_names_return_empty_not_panic() {
        let (s, g) = graph();
        assert!(g.requires("nope").is_empty());
        assert!(g.required_by("nope").is_empty());
        assert!(g.transitive_required_by("nope", 5).is_empty());
        assert_eq!(g.depth_from_explicit(&s, "nope"), None);
    }
    #[test]
    fn inclusive_counts_new_orphans_once_and_stops_at_shared_files() {
        use InstallReason::*;
        let mut s = scan();
        s.packages = vec![
            pkg("app", Explicit, &["a", "b", "shared", "manual"], &[]),
            pkg("a", Dependency, &["child"], &[]),
            pkg("b", Dependency, &["child"], &[]),
            pkg("child", Dependency, &[], &[]),
            pkg("shared", Dependency, &[], &[]),
            pkg("manual", Explicit, &[], &[]),
            pkg("other", Explicit, &["shared"], &[]),
        ];
        for p in &mut s.packages {
            p.size_bytes = Some(10);
        }
        let g = DepGraph::build(&s);
        assert_eq!(g.sizes(&s)[0], (Some(10), Some(40)));
        s.packages[3].size_bytes = None;
        assert_eq!(g.sizes(&s)[0], (Some(10), None));
    }
    #[test]
    fn ambiguous_names_and_cycles_do_not_inflate_sizes() {
        let mut s = scan();
        for p in &mut s.packages {
            p.size_bytes = Some(1);
        }
        s.packages[2].depends_on.push("bash".into());
        assert_eq!(DepGraph::build(&s).sizes(&s)[1].1, Some(2));
        s.packages.push(s.packages[2].clone());
        assert_eq!(DepGraph::build(&s).sizes(&s)[1].1, None);
    }
    #[test]
    fn virtual_consumer_blocks_credit_in_either_provider_order() {
        use InstallReason::*;
        let mut s = scan();
        s.packages = vec![
            pkg("app", Explicit, &["p"], &[]),
            pkg("other", Explicit, &["alias"], &[]),
            pkg("q", Dependency, &[], &["alias"]),
            pkg("p", Dependency, &[], &["alias"]),
        ];
        for p in &mut s.packages {
            p.size_bytes = Some(10);
        }
        for _ in 0..2 {
            let sizes = DepGraph::build(&s).sizes(&s);
            assert_eq!(sizes[0], (Some(10), None));
            assert_eq!(sizes[1].1, None);
            s.packages.swap(2, 3);
        }
        s.packages[1].depends_on.clear();
        assert_eq!(DepGraph::build(&s).sizes(&s)[0].1, Some(20));
        s.packages[3].required_by.push("unresolved".into());
        assert_eq!(DepGraph::build(&s).sizes(&s)[0].1, None);
    }

    #[test]
    fn an_installed_name_too_old_for_the_dep_leaves_it_to_the_provider() {
        let mut s = scan();
        let mut alt = pkg("foo-alt", InstallReason::Dependency, &[], &["foo"]);
        alt.required_by = vec!["app".into()];
        s.packages.extend([
            pkg("foo", InstallReason::Dependency, &[], &[]),
            alt,
            pkg("app", InstallReason::Explicit, &["foo"], &[]),
        ]);
        let g = DepGraph::build(&s);
        assert_eq!(g.required_by("foo-alt"), ["app"]);
        assert!(g.required_by("foo").is_empty());
    }

    #[test]
    fn a_provider_pacman_does_not_name_is_a_guess() {
        let mut s = scan();
        s.packages.extend([
            pkg("jre8", InstallReason::Dependency, &[], &["java"]),
            pkg("app", InstallReason::Explicit, &["java"], &[]),
        ]);
        let edges = DepGraph::build(&s).required_by_edges("jre8");
        assert_eq!(edges, [("app".to_string(), Confidence::Unknown)]);
    }
}
