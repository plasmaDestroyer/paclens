//! The *plan* step (P4): turn a `ScanResult` + a per-source selection into an
//! `ActionPlan`. Pure — same inputs, same output; never runs anything (that is
//! the executor's job). Both `paclens update --dry-run` and the TUI
//! update screen build their plan here, so they can never disagree (P5).

use std::path::Path;

use crate::analyzer::{DepGraph, Verdict, WhyDetail, WhyReport, why_package};
use crate::cli::output::Kind;
use crate::model::{
    ActionKind, ActionPlan, ActionStep, Confidence, Direction, FlatpakScope, MigrationReport,
    OverlapCandidate, Package, PathKind, PathMapping, ScanResult, SourceId, SourceKind,
};
use crate::providers::{aur, cargo, flatpak, pacman};

/// One step as the planner decided it, before it becomes an `ActionStep`.
///
/// A named struct rather than a tuple because `privileged` and `interactive`
/// are both bools: transposed, they would run an AUR build as root and hand
/// pacman's conflict prompt to a thread nobody is watching.
struct Built {
    command: Vec<String>,
    privileged: bool,
    interactive: bool,
    pacman_db: bool,
    after: Option<SourceId>,
    targets: Vec<String>,
    label: String,
}

/// Wrap only runnable updates. A filter or retry cannot leave hooks alone.
pub fn with_hooks(
    mut plan: ActionPlan,
    update: &crate::config::schema::Update,
    tool: Option<&str>,
) -> ActionPlan {
    if crate::executor::executable_steps(&plan, tool) == 0 {
        return plan;
    }
    let hooks = |commands: &[String], kind, name: &str| {
        commands
            .iter()
            .enumerate()
            .map(|(i, cmd)| ActionStep {
                kind,
                source_id: SourceId(name.into()),
                label: format!("{name} {}", i + 1),
                command: vec!["/bin/sh".into(), "-c".into(), cmd.clone()],
                targets: Vec::new(),
                privileged: false,
                interactive: true,
                pacman_db: false,
                after: None,
            })
            .collect::<Vec<_>>()
    };
    plan.steps.splice(
        ..0,
        hooks(&update.pre_commands, ActionKind::PreHook, "pre-hook"),
    );
    plan.steps.extend(hooks(
        &update.post_commands,
        ActionKind::PostHook,
        "post-hook",
    ));
    plan
}

/// Restart the quiet helpers once packages are updated (`paclens restart
/// --auto`, which checks for itself whether it should). Right after the last
/// step on pacman's db, so sudo can be locked before anything else builds.
/// Under the post-hook id: no failure of the update.
/// `config_args`: [`crate::config::Config::file_args`].
pub fn with_restarts(
    mut plan: ActionPlan,
    tool: Option<&str>,
    config_args: &[String],
) -> ActionPlan {
    let updates = |s: &ActionStep| s.pacman_db && crate::executor::skip_reason(s, tool).is_none();
    let Some(last) = plan.steps.iter().rposition(updates) else {
        return plan;
    };
    // An update can replace this very file; its path stays.
    let program = std::env::current_exe()
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .unwrap_or_else(|| "paclens".into());
    let mut command = vec![program, "restart".into(), "--auto".into()];
    command.extend_from_slice(config_args);
    let restart = ActionStep {
        kind: ActionKind::Restart,
        source_id: SourceId("post-hook".into()),
        label: "restart services".into(),
        command,
        targets: Vec::new(),
        privileged: false,
        interactive: true,
        pacman_db: false,
        after: None,
    };
    plan.steps.insert(last + 1, restart);
    plan
}

/// Build a plan that runs every available, enabled source's update command
/// **without having checked what is pending** (user decision 2026-09-17).
///
/// `paclens update` used to scan first, which meant waiting on
/// `checkupdates`, the AUR helper and `flatpak remote-ls` — every one of them
/// a network round trip — to produce a list that pacman then recomputes for
/// itself a second later. Someone who has typed `update` has already decided;
/// the check only delays the thing they asked for.
///
/// P1 is untouched: the exact commands still print before anything runs, and
/// the confirmation still gates them. What is gone is the package list, which
/// was never what P1 asked for — "not a summary of it, the commands".
///
/// The TUI's `u` builds the same plan: a cached pending list can be an hour
/// old, and planning from it skipped sources that had gained updates since.
pub fn plan_full_upgrade(scan: &ScanResult, is_enabled: impl Fn(&SourceId) -> bool) -> ActionPlan {
    let mut steps = Vec::new();

    for source in &scan.sources {
        if !source.available || !is_enabled(&source.id) {
            continue;
        }
        let targets: Vec<String> = scan
            .updates
            .iter()
            .filter(|u| u.source_id == source.id)
            .map(|u| u.package_name.clone())
            .collect();
        // A source with no known updates still gets its command: the tool
        // checks for itself, and says "nothing to do" faster than a scan.
        // Most sources are one step. Flatpak is one source updated by one
        // tool, but separate installations need separate commands with different
        // privilege — so a source contributes a *list* of steps (design §13,
        // 2026-09-07).
        let built: Vec<Built> = match &source.kind {
            SourceKind::Pacman => vec![Built {
                command: pacman::update_command(),
                privileged: true,
                // `-Syu` asks which provider to keep, what to replace, how to
                // resolve a conflict. Answering those is the entire reason
                // `--noconfirm` is banned (design §3), so the step owns the
                // terminal.
                interactive: true,
                pacman_db: true,
                after: None,
                targets,
                label: source.id.to_string(),
            }],
            // An AUR helper is never run under sudo — it self-elevates for the
            // install step after building as the user.
            //
            // The helper comes from the scan rather than from `PATH`: this
            // function is pure (P5), and a plan naming a helper the scan did
            // not use would be a plan for a different machine. `None` should
            // be unreachable here, since a scan with no helper marks the aur
            // source unavailable and the loop already skipped it — but the
            // plan is what the user is asked to confirm, so it invents nothing.
            SourceKind::Aur => match scan.aur_helper.helper() {
                Some(helper) => vec![Built {
                    command: aur::update_command(helper),
                    privileged: false,
                    // A helper shows PKGBUILD diffs, asks whether to proceed,
                    // and prompts for the password of the install step it
                    // elevates for itself. It owns the terminal too.
                    interactive: true,
                    // Its full upgrade touches pacman's database.
                    pacman_db: true,
                    after: None,
                    targets,
                    label: source.id.to_string(),
                }],
                None => continue,
            },
            // Everything cargo installs lives under `$HOME`, so no step it
            // produces is ever privileged. `cargo-update` is what does the
            // updating; without it the source has no update path and the scan
            // records no updates, so this arm is not reached.
            SourceKind::Cargo => vec![Built {
                command: cargo::update_command(),
                privileged: false,
                // `cargo install-update -a` asks nothing; it prints what it
                // rebuilds and exits.
                interactive: false,
                pacman_db: false,
                // It compiles with the toolchain rustup replaces.
                after: Some(SourceId::rustup()),
                targets,
                label: source.id.to_string(),
            }],
            // remote-ls reports IDs only. Include every installation holding
            // an ID, once per installation even when several branches match.
            SourceKind::Flatpak => {
                let mut roots =
                    std::collections::BTreeMap::<&str, std::collections::HashSet<&str>>::new();
                if source.last_scanned.is_none() || source.scan_error.is_some() {
                    roots.entry("user").or_default();
                    roots.entry("system").or_default();
                }
                for p in scan.packages.iter().filter(|p| p.source_id == source.id) {
                    if let Some(root) = flatpak_root(p) {
                        roots.entry(root).or_default().insert(&p.name);
                    }
                }
                // Preserve the unprivileged fallback for unplaced updates.
                for name in &targets {
                    if !roots.values().any(|ids| ids.contains(name.as_str())) {
                        roots.entry("user").or_default().insert(name);
                    }
                }
                let mut steps: Vec<_> = roots
                    .into_iter()
                    .map(|(root, ids)| Built {
                        command: flatpak::update_command(root),
                        privileged: root != "user",
                        interactive: false,
                        pacman_db: false,
                        after: None,
                        targets: targets
                            .iter()
                            .filter(|name| ids.contains(name.as_str()))
                            .cloned()
                            .collect(),
                        label: format!("{} · {root}", source.id),
                    })
                    .collect();
                steps.sort_by_key(|step| step.privileged);
                steps
            }
            // A simple-source row: unprivileged, and it asks nothing.
            // Every other kind is a row of the simple-source table.
            // A row with no update command is report-only: no step.
            kind => match crate::providers::simple::for_kind(kind).and_then(|r| r.update) {
                Some(update) => vec![Built {
                    command: {
                        let mut command = update();
                        if *kind == SourceKind::Npm {
                            let Some(Ok(prefix)) = &scan.npm_prefix else {
                                continue;
                            };
                            command.extend(["--prefix".into(), prefix.clone()]);
                        }
                        command
                    },
                    privileged: false,
                    interactive: false,
                    pacman_db: false,
                    after: None,
                    targets,
                    label: source.id.to_string(),
                }],
                None => continue,
            },
        };
        for b in built {
            steps.push(ActionStep {
                source_id: source.id.clone(),
                kind: ActionKind::Update,
                targets: b.targets,
                command: b.command,
                label: b.label,
                privileged: b.privileged,
                interactive: b.interactive,
                pacman_db: b.pacman_db,
                after: b.after,
            });
        }
    }

    ActionPlan { steps }
}

/// The Flatpak installation a package lives in.
fn flatpak_root(p: &crate::model::Package) -> Option<&str> {
    let named = p.installation.as_deref().filter(|name| !name.is_empty());
    Some(named.unwrap_or(p.scope?.label()))
}

/// Rebuild these AUR packages. Never under sudo: the helper builds as you and
/// elevates for the install itself.
pub fn plan_rebuild(helper: aur::AurHelper, names: &[String]) -> ActionPlan {
    ActionPlan {
        steps: vec![ActionStep {
            source_id: SourceId::aur(),
            kind: ActionKind::Update,
            targets: names.to_vec(),
            command: aur::rebuild_command(helper, names),
            label: "aur · rebuild".into(),
            privileged: false,
            interactive: true,
            pacman_db: true,
            after: None,
        }],
    }
}

/// Narrow each picked source's step to the packages named for it (#88). An
/// error names a source that only updates as a whole.
pub fn only_packages(
    mut plan: ActionPlan,
    scan: &ScanResult,
    picks: &std::collections::BTreeMap<SourceId, Vec<String>>,
) -> anyhow::Result<ActionPlan> {
    for (id, names) in picks {
        let kind = scan.sources.iter().find(|s| &s.id == id).map(|s| &s.kind);
        for step in plan.steps.iter_mut().filter(|s| &s.source_id == id) {
            let mut names = names.clone();
            match kind {
                // One package ahead of the rest is a partial upgrade
                // (design §3).
                Some(SourceKind::Pacman | SourceKind::Aur) => {
                    return Err(Kind::Refused.stop(format!(
                        "{id} cannot update single packages: a partial upgrade can break the \
                         system. `paclens update {id}` updates all of them"
                    )));
                }
                // These end in "everything": `-a`, `--all`.
                Some(SourceKind::Cargo | SourceKind::Uv) => {
                    step.command.pop();
                }
                Some(SourceKind::Pipx) => {
                    step.command = vec!["pipx".into(), "upgrade".into()];
                }
                // Each installation gets only the apps it has.
                Some(SourceKind::Flatpak) => names.retain(|name| {
                    scan.packages.iter().any(|p| {
                        &p.source_id == id
                            && &p.name == name
                            && flatpak_root(p)
                                .is_some_and(|root| step.command == flatpak::update_command(root))
                    })
                }),
                Some(SourceKind::Brew | SourceKind::Rustup | SourceKind::Npm) => {}
                _ => {
                    let why = format!("{id} can only be updated as a whole");
                    return Err(Kind::Usage.stop(why));
                }
            }
            step.command.extend(names.iter().cloned());
            step.targets = names;
        }
        // With no name left the command would update everything.
        plan.steps
            .retain(|s| &s.source_id != id || !s.targets.is_empty());
    }
    Ok(plan)
}

/// The pairs a migration would actually copy: from-side exists, not a cache
/// (regenerates). Shared by the plan builder and [`rollback_lines`] so the
/// two can never disagree about indices.
fn actionable(report: &MigrationReport) -> Vec<(usize, &PathMapping)> {
    report
        .mappings
        .iter()
        .filter(|m| m.kind != PathKind::Cache)
        .filter(|m| m.endpoints(report.direction).1.is_some())
        .enumerate()
        .collect()
}

/// `~/…` → absolute, for the exact argv (display keeps the `~` form).
fn expand(home: &Path, path: &str) -> String {
    home.join(path.trim_start_matches("~/"))
        .display()
        .to_string()
}

/// A new profile has no previous contents to save.
pub fn migration_has_backup(report: &MigrationReport) -> bool {
    actionable(report)
        .iter()
        .any(|(_, m)| m.endpoints(report.direction).3.is_some())
}

/// Backup file name inside the backup dir: index-prefixed leaf, so two
/// targets with the same last component cannot collide.
fn backup_leaf(index: usize, to: &str) -> String {
    let leaf = to.rsplit('/').next().unwrap_or(to);
    format!("{index}-{leaf}")
}

/// Build the migration copy plan: back up every target dir
/// that already exists into `backup_dir`, then `cp -aT` each actionable pair.
/// All commands run as the user — profile data under `~` is user-owned even
/// for system-scope apps — and the plan never contains an `rm`: source data
/// is never deleted (roadmap rule), rollback stays possible.
pub fn plan_migration(
    report: &MigrationReport,
    candidate: &OverlapCandidate,
    home: &Path,
    backup_dir: &Path,
) -> ActionPlan {
    let source_id = target_source_id(report.direction, candidate);
    let step = |targets: Vec<String>, command: Vec<String>| ActionStep {
        label: source_id.to_string(),
        source_id: source_id.clone(),
        kind: ActionKind::Migrate,
        targets,
        command,
        // Profile data under `~` is user-owned even for a system-scope app.
        privileged: false,
        // `mkdir -p` and `cp -aT` ask nothing.
        interactive: false,
        pacman_db: false,
        after: None,
    };
    let argv = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();

    let pairs = actionable(report);
    let mut steps = Vec::new();

    if migration_has_backup(report) {
        let dir = backup_dir.display().to_string();
        if let Some(parent) = backup_dir.parent() {
            let parent = parent.display().to_string();
            steps.push(step(vec![parent.clone()], argv(&["mkdir", "-p", &parent])));
        }
        // Claim exactly the directory shown at review. A collision must
        // stop the run before cp can merge two sets of backups.
        steps.push(step(vec![dir.clone()], argv(&["mkdir", "-m", "700", &dir])));
        for (i, m) in &pairs {
            let (_, _, to, Some(_)) = m.endpoints(report.direction) else {
                continue;
            };
            let dest = backup_dir.join(backup_leaf(*i, to)).display().to_string();
            steps.push(step(
                vec![to.to_string()],
                argv(&["cp", "-aT", &expand(home, to), &dest]),
            ));
        }
    }

    for (_, m) in &pairs {
        let (from, _, to, existing) = m.endpoints(report.direction);
        let to_abs = expand(home, to);
        if let Some(parent) = Path::new(&to_abs).parent() {
            let parent = parent.display().to_string();
            steps.push(step(vec![to.to_string()], argv(&["mkdir", "-p", &parent])));
        }
        // A target absent at scan time has no backup. Refuse to merge
        // into a profile created in the meantime.
        if existing.is_none() {
            steps.push(step(
                vec![to.to_string()],
                argv(&["mkdir", "-m", "700", &to_abs]),
            ));
        }
        steps.push(step(
            vec![to.to_string()],
            argv(&["cp", "-aT", &expand(home, from), &to_abs]),
        ));
    }

    ActionPlan { steps }
}

/// The rollback instructions for a migration plan: shown after
/// the run and never executed by paclens. Targets that were backed up restore
/// from the backup; targets the run created fresh just get removed. Quoted,
/// since these are pasted into a shell.
pub fn rollback_lines(report: &MigrationReport, home: &Path, backup_dir: &Path) -> Vec<String> {
    let line = |argv: &[&str]| {
        let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
        crate::format::display_command(&argv)
    };
    actionable(report)
        .iter()
        .map(|(i, m)| {
            let (_, _, to, to_bytes) = m.endpoints(report.direction);
            let target = expand(home, to);
            let remove = line(&["rm", "-rf", &target]);
            if to_bytes.is_none() {
                return remove;
            }
            let saved = backup_dir.join(backup_leaf(*i, to)).display().to_string();
            format!("{remove} && {}", line(&["cp", "-aT", &saved, &target]))
        })
        .collect()
}

/// The command, target and privilege of one Flatpak app's uninstall. `None`
/// when the scan does not say exactly which ref and installation it is.
fn flatpak_uninstall(
    name: &str,
    scope: Option<FlatpakScope>,
    installation: Option<&str>,
    reference: Option<&str>,
) -> Option<(Vec<String>, String, bool)> {
    let scope = scope?;
    let flag = match (scope, installation?) {
        (FlatpakScope::User, "user") | (FlatpakScope::System, "system") => scope.flag().to_owned(),
        (FlatpakScope::System, name) if !name.is_empty() && name != "user" => {
            format!("--installation={name}")
        }
        _ => return None,
    };
    let reference = reference?;
    let mut parts = reference.split('/');
    if parts.next() != Some(name)
        || parts.next()?.is_empty()
        || parts.next()?.is_empty()
        || parts.next().is_some()
    {
        return None;
    }
    let target = format!("app/{reference}");
    let command = vec!["flatpak".into(), "uninstall".into(), flag, target.clone()];
    Some((command, target, scope.needs_privilege()))
}

/// Packages the machine itself uses. No package requires them, so the graph
/// calls them safe to remove, and it is wrong.
pub fn machine_needs(name: &str) -> bool {
    name.starts_with("linux")
        || [
            "base",
            "grub",
            "limine",
            "refind",
            "syslinux",
            "amd-ucode",
            "intel-ucode",
        ]
        .contains(&name)
}

/// What [`plan_install`] cannot read out of the picks.
#[derive(Debug, Default)]
pub struct InstallContext {
    pub helper: Option<aur::AurHelper>,
    /// npm's own prefix: without one of yours, a global install needs root.
    pub npm_prefix: Option<String>,
    /// Update the system along with it. A package from a database newer than
    /// the rest of the system is a partial upgrade (design §3).
    pub upgrade: bool,
}

/// Install what was picked from a search. One command for each tool; the
/// ones that take a single name get one each.
pub fn plan_install(
    picks: &[crate::providers::search::Hit],
    context: &InstallContext,
) -> Result<ActionPlan, String> {
    let argv = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let mut steps: Vec<ActionStep> = Vec::new();
    // pacman and the helper share a database: pacman first, the way an
    // update runs them. It also goes when only the system needs updating.
    let mut add = |id: &SourceId, base: Vec<String>, name: String, target: Option<&str>| {
        let alpm = [SourceId::pacman(), SourceId::aur()].contains(id);
        let same = |s: &&mut ActionStep| &s.source_id == id && s.command.starts_with(&base);
        let one_each = [SourceId::uv(), SourceId::pipx()].contains(id);
        if let Some(step) = steps.iter_mut().find(same).filter(|_| !one_each) {
            step.command.extend(target.map(String::from));
            step.targets.push(name);
            return;
        }
        let mut command = base;
        command.extend(target.map(String::from));
        steps.push(ActionStep {
            source_id: id.clone(),
            kind: ActionKind::Install,
            label: format!("{id} · install"),
            targets: vec![name],
            privileged: *id == SourceId::pacman() || command.iter().any(|a| a == "--system"),
            // These list what comes along and ask. The others just start.
            interactive: alpm || *id == SourceId::flatpak(),
            pacman_db: alpm,
            after: None,
            command,
        });
    };
    let of = |id: SourceId| picks.iter().filter(move |hit| hit.source == id);
    let pacman = argv(&["pacman", if context.upgrade { "-Syu" } else { "-S" }]);
    for hit in of(SourceId::pacman()) {
        let target = format!("{}/{}", hit.repo, hit.name);
        add(&hit.source, pacman.clone(), hit.name.clone(), Some(&target));
    }
    if context.upgrade
        && of(SourceId::aur()).next().is_some()
        && of(SourceId::pacman()).next().is_none()
    {
        add(&SourceId::pacman(), pacman, "the system".into(), None);
    }
    for hit in picks.iter().filter(|hit| hit.source != SourceId::pacman()) {
        let name = hit.name.as_str();
        let (base, target) = match hit.source.as_str() {
            "aur" => {
                let helper = context
                    .helper
                    .ok_or("no AUR helper found (paru, yay or pikaur)")?;
                (argv(&[helper.bin(), "-S"]), format!("aur/{name}"))
            }
            "flatpak" => {
                let scope = hit.scope.ok_or("no Flatpak installation has its remote")?;
                (
                    argv(&["flatpak", "install", scope.flag(), &hit.repo]),
                    name.into(),
                )
            }
            "cargo" => (argv(&["cargo", "install"]), name.into()),
            "uv" => (argv(&["uv", "tool", "install"]), name.into()),
            "pipx" => (argv(&["pipx", "install"]), name.into()),
            "npm" => {
                let prefix = context.npm_prefix.as_deref().ok_or(
                    "npm's global folder is not yours: npm config set prefix ~/.local first",
                )?;
                (
                    argv(&["npm", "install", "-g", "--prefix", prefix]),
                    name.into(),
                )
            }
            other => return Err(format!("paclens cannot install from {other}")),
        };
        add(&hit.source, base, hit.name.clone(), Some(&target));
    }
    // sudo is locked before the rest start: they run strangers' code.
    steps.sort_by_key(|step| !step.privileged && step.source_id != SourceId::aur());
    Ok(ActionPlan { steps })
}

/// Remove one package whose why report is on screen (#48). Only a confirmed
/// "nothing needs it" gives a plan; everything else is the reason it does not
/// (design §3).
pub fn plan_remove(why: &WhyDetail, pkg: &Package) -> Result<ActionPlan, String> {
    let name = &pkg.name;
    match (&why.verdict, why.confidence) {
        // A guess names nobody.
        (_, Confidence::Unknown) => {
            return Err(format!("{name} stays: cannot tell what would break"));
        }
        (Verdict::IsADependency, _) => {
            let more = match why.required_by.len() {
                0 | 1 => String::new(),
                n => format!(" and {} more", n - 1),
            };
            let first = why.required_by.first().map_or("something", String::as_str);
            return Err(format!("{name} stays: needed by {first}{more}"));
        }
        (Verdict::LikelySafe, Confidence::Confirmed) => {}
        _ => return Err(format!("{name} stays: cannot tell what would break")),
    }
    let alpm = [SourceId::pacman(), SourceId::aur()].contains(&pkg.source_id);
    if alpm && machine_needs(name) {
        return Err(format!(
            "{name} stays: this machine may not start without it"
        ));
    }
    let (command, target, privileged) = if alpm {
        let command = vec!["pacman".into(), "-Rns".into(), name.clone()];
        (command, name.clone(), true)
    } else if pkg.source_id == SourceId::flatpak() {
        flatpak_uninstall(
            name,
            pkg.scope,
            pkg.installation.as_deref(),
            pkg.flatpak_ref.as_deref(),
        )
        .ok_or(format!("{name} stays: its exact Flatpak ref is unknown"))?
    } else {
        return Err("only pacman, AUR and Flatpak packages can be removed here".into());
    };
    Ok(ActionPlan {
        steps: vec![ActionStep {
            label: format!("{} · remove", pkg.source_id),
            source_id: pkg.source_id.clone(),
            kind: ActionKind::Remove,
            targets: vec![target],
            command,
            privileged,
            // Both tools list what goes and ask before doing it.
            interactive: true,
            pacman_db: alpm,
            after: None,
        }],
    })
}

/// Clean pacman's cache with the command the shown figure was measured for
/// (#42). `None` when there is nothing it would free, or no figure.
pub fn plan_clean_pacman(sizes: &crate::model::CacheSizes) -> Option<ActionPlan> {
    sizes.pacman_cache_reclaimable_bytes.filter(|n| *n > 0)?;
    let step = |command: &str| ActionStep {
        label: "pacman · cache".into(),
        source_id: SourceId::pacman(),
        kind: ActionKind::Remove,
        targets: vec!["old package files".into()],
        command: command.split_whitespace().map(String::from).collect(),
        privileged: true,
        interactive: false,
        // Not while pacman may be downloading into the same folder.
        pacman_db: true,
        after: None,
    };
    // This runs as root and comes from the cache file, which any program of
    // the user's can edit: only the two commands the scanner writes pass.
    let ours = |c: &str| {
        let count = c
            .strip_prefix("paccache -rk")
            .or_else(|| c.strip_prefix("paccache -ruk"));
        count.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let commands: Vec<&str> = sizes.paccache.split(" && ").collect();
    commands.iter().all(|c| ours(c)).then(|| ActionPlan {
        steps: commands.into_iter().map(step).collect(),
    })
}

/// Clean the AUR helper's build cache with its own command, which asks first.
pub fn plan_clean_aur(helper: aur::AurHelper) -> ActionPlan {
    ActionPlan {
        steps: vec![ActionStep {
            label: "aur · cache".into(),
            source_id: SourceId::aur(),
            kind: ActionKind::Remove,
            targets: vec!["AUR build files".into()],
            command: helper.clean_command(),
            privileged: false,
            interactive: true,
            pacman_db: false,
            after: None,
        }],
    }
}

/// Why some stale services are missing from the restart list.
pub fn kept_note(kept: &[String]) -> String {
    format!("{} not offered: {}", kept.len(), kept.join(", "))
}

/// Restart these units, and with `system` let `checkservices` look at the
/// system's own, which it asks about itself.
pub fn plan_restart(units: &[crate::analyzer::StaleUnit], system: bool) -> ActionPlan {
    use crate::analyzer::services::{UnitScope, system_check_command};
    let step = |targets: Vec<String>, command, privileged, interactive| ActionStep {
        label: "services".into(),
        source_id: SourceId("services".into()),
        kind: ActionKind::Restart,
        targets,
        command,
        privileged,
        interactive,
        pacman_db: false,
        after: None,
    };
    let mut steps = Vec::new();
    for (scope, start) in [
        (
            UnitScope::User,
            &["systemctl", "--user", "restart", "--"][..],
        ),
        (UnitScope::System, &["systemctl", "restart", "--"][..]),
    ] {
        let names: Vec<String> = units
            .iter()
            .filter(|u| u.scope == scope && u.restart_command().is_some())
            .map(|u| u.unit.clone())
            .collect();
        if !names.is_empty() {
            let mut command: Vec<String> = start.iter().map(|s| s.to_string()).collect();
            command.extend(names.iter().cloned());
            steps.push(step(names, command, scope == UnitScope::System, false));
        }
    }
    if system {
        steps.push(step(Vec::new(), system_check_command(), true, true));
    }
    ActionPlan { steps }
}

/// The source side's removal plan: offered only after the user verified the
/// target works, always behind its own confirmation, and held to the same
/// verdict as any other removal ([`plan_remove`]).
pub fn plan_removal(
    report: &MigrationReport,
    candidate: &OverlapCandidate,
    scan: &ScanResult,
    graph: &DepGraph,
    depth: u32,
) -> Result<ActionPlan, String> {
    let pkg = source_side(report, candidate, scan).ok_or("the source side is not installed")?;
    match why_package(scan, graph, pkg, depth) {
        WhyReport::Found(why) => plan_remove(&why, pkg),
        WhyReport::NotFound { .. } => Err(format!("{} is not installed", pkg.name)),
    }
}

/// The install a migration copied from, as the scan has it now.
pub fn source_side<'a>(
    report: &MigrationReport,
    candidate: &OverlapCandidate,
    scan: &'a ScanResult,
) -> Option<&'a Package> {
    let side = match report.direction {
        Direction::ToFlatpak => candidate.native_package.as_ref(),
        Direction::ToNative => candidate.flatpak_app.as_ref(),
    };
    let side = side?;
    scan.packages.iter().find(|p| {
        p.name == side.name
            && p.source_id == side.source_id
            && p.installation == side.installation
            && p.flatpak_ref == side.flatpak_ref
    })
}

/// Where a migration's backups land:
/// `~/.local/share/paclens/backups/<native-name>/<timestamp>/`.
pub fn migration_backup_dir(home: &Path, candidate: &OverlapCandidate) -> std::path::PathBuf {
    let name = candidate
        .native_package
        .as_ref()
        .map(|p| p.name.as_str())
        .unwrap_or("app");
    home.join(".local/share/paclens/backups")
        .join(name)
        .join(chrono::Local::now().format("%Y%m%d-%H%M%S").to_string())
}

/// Whose files the copy steps touch, for honest labeling in logs/console.
fn target_source_id(direction: Direction, candidate: &OverlapCandidate) -> SourceId {
    let side = match direction {
        Direction::ToFlatpak => candidate.flatpak_app.as_ref(),
        Direction::ToNative => candidate.native_package.as_ref(),
    };
    side.map(|p| p.source_id.clone())
        .unwrap_or_else(SourceId::pacman)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CacheSizes, PendingUpdate, SCHEMA_VERSION, Source, SourceKind};
    use chrono::Utc;

    fn upd(name: &str, source: SourceId) -> PendingUpdate {
        PendingUpdate {
            package_name: name.to_string(),
            current_version: "1".to_string(),
            available_version: "2".to_string(),
            source_id: source,
            size: Default::default(),
        }
    }

    fn source(id: SourceId, kind: SourceKind, available: bool) -> Source {
        Source {
            id,
            kind,
            available,
            // A scanned source: what is installed in each scope is known.
            last_scanned: Some(Utc::now()),
            accurate_updates: true,
            scan_error: None,
        }
    }

    #[test]
    fn restarts_follow_the_last_update_of_packages() {
        let step = |id: &str, pacman_db| ActionStep {
            kind: ActionKind::Update,
            source_id: SourceId(id.into()),
            label: id.into(),
            command: vec![id.into()],
            targets: Vec::new(),
            privileged: pacman_db,
            interactive: true,
            pacman_db,
            after: None,
        };
        let plan = |steps| ActionPlan { steps };
        let one = plan(vec![step("cargo", false)]);
        assert_eq!(with_restarts(one.clone(), Some("sudo"), &[]), one);
        let pacman = plan(vec![step("pacman", true)]);
        assert_eq!(
            with_restarts(pacman.clone(), None, &[]),
            pacman,
            "it is skipped"
        );
        let all = plan(vec![
            step("pacman", true),
            step("aur", true),
            step("cargo", false),
        ]);
        let other = ["--config".to_string(), "/etc/other.toml".into()];
        let all = with_restarts(all, Some("sudo"), &other);
        let labels: Vec<_> = all.steps.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["pacman", "aur", "restart services", "cargo"]);
        let restart = &all.steps[2];
        assert_eq!(
            restart.command[1..],
            ["restart", "--auto", "--config", "/etc/other.toml"]
        );
        assert!(restart.kind == ActionKind::Restart && !restart.privileged);
    }

    #[test]
    fn a_restart_names_every_picked_unit_and_never_a_critical_one() {
        use crate::analyzer::{StaleUnit, services::UnitScope};
        let unit = |unit: &str, scope, session_critical| StaleUnit {
            unit: unit.into(),
            scope,
            processes: Vec::new(),
            files: Vec::new(),
            session_critical,
        };
        let units = [
            unit("pipewire.service", UnitScope::User, false),
            unit("wireplumber.service", UnitScope::User, false),
            unit("mine.service", UnitScope::System, false),
            unit("dbus-broker.service", UnitScope::User, true),
            unit("app.scope", UnitScope::User, false),
        ];
        let plan = plan_restart(&units, true);
        let shown: Vec<_> = plan
            .steps
            .iter()
            .map(|s| (s.command.join(" "), s.privileged))
            .collect();
        assert_eq!(
            shown[..2],
            [
                (
                    "systemctl --user restart -- pipewire.service wireplumber.service".into(),
                    false
                ),
                ("systemctl restart -- mine.service".into(), true),
            ]
        );
        assert!(shown[2].0.starts_with("checkservices -P -F -i") && shown[2].1);
        assert!(plan_restart(&units[3..], false).is_empty());
    }

    #[test]
    fn npm_requires_a_verified_pinned_user_prefix() {
        let mut s = scan();
        s.sources = vec![source(SourceId::npm(), SourceKind::Npm, true)];
        assert!(plan_full_upgrade(&s, |_| true).is_empty());
        s.npm_prefix = Some(Err("not user-owned".into()));
        assert!(plan_full_upgrade(&s, |_| true).is_empty());
        assert!(
            s.source_note(&SourceId::npm())
                .unwrap()
                .contains("not user-owned")
        );
        s.npm_prefix = Some(Ok("/home/me/node tools".into()));
        let plan = plan_full_upgrade(&s, |_| true);
        assert_eq!(
            plan.steps[0].command,
            ["npm", "update", "-g", "--prefix", "/home/me/node tools"]
        );
        assert!(!plan.requires_sudo());
    }

    #[test]
    fn naming_packages_narrows_only_their_own_source() {
        let mut s = scan();
        s.sources = vec![
            source(SourceId::cargo(), SourceKind::Cargo, true),
            source(SourceId::uv(), SourceKind::Uv, true),
            source(SourceId::pipx(), SourceKind::Pipx, true),
            source(SourceId::npm(), SourceKind::Npm, true),
            source(SourceId::brew(), SourceKind::Brew, true),
        ];
        s.npm_prefix = Some(Ok("/p".into()));
        let picks = |ids: &[SourceId]| {
            ids.iter()
                .map(|id| (id.clone(), vec!["a".to_string(), "b".into()]))
                .collect()
        };
        let all = plan_full_upgrade(&s, |_| true);
        let ids = [
            SourceId::cargo(),
            SourceId::uv(),
            SourceId::pipx(),
            SourceId::npm(),
        ];
        let plan = only_packages(all, &s, &picks(&ids)).unwrap();
        let commands: Vec<String> = plan.steps.iter().map(|s| s.command.join(" ")).collect();
        assert_eq!(
            commands,
            [
                "cargo install-update a b",
                "uv tool upgrade a b",
                "pipx upgrade a b",
                "npm update -g --prefix /p a b",
                "brew upgrade",
            ]
        );
    }

    #[test]
    fn a_flatpak_is_named_only_where_it_is_installed() {
        let mut s = scan();
        s.sources = vec![source(SourceId::flatpak(), SourceKind::Flatpak, true)];
        s.packages = [
            ("org.example.A", FlatpakScope::User),
            ("org.example.B", FlatpakScope::System),
            ("org.example.Both", FlatpakScope::User),
            ("org.example.Both", FlatpakScope::System),
        ]
        .map(|(name, scope)| flatpak_pkg(name, scope))
        .into();
        let commands = |names: &[&str]| -> Vec<String> {
            let names = names.iter().map(|n| n.to_string()).collect();
            let picks = [(SourceId::flatpak(), names)].into();
            let plan = only_packages(plan_full_upgrade(&s, |_| true), &s, &picks).unwrap();
            plan.steps.iter().map(|s| s.command.join(" ")).collect()
        };
        let user = "flatpak update --user --noninteractive";
        let system = "flatpak update --system --noninteractive";
        assert_eq!(
            commands(&["org.example.A", "org.example.B"]),
            [
                format!("{user} org.example.A"),
                format!("{system} org.example.B")
            ]
        );
        assert_eq!(
            commands(&["org.example.Both"]),
            [
                format!("{user} org.example.Both"),
                format!("{system} org.example.Both")
            ]
        );
        assert_eq!(
            commands(&["org.example.A"]),
            [format!("{user} org.example.A")]
        );
    }

    #[test]
    fn single_pacman_and_aur_packages_are_refused() {
        let mut s = scan();
        s.sources = vec![
            source(SourceId::pacman(), SourceKind::Pacman, true),
            source(SourceId::aur(), SourceKind::Aur, true),
        ];
        s.aur_helper = crate::providers::aur::HelperChoice::Detected(aur::AurHelper::Paru);
        for id in [SourceId::pacman(), SourceId::aur()] {
            let picks = [(id, vec!["linux".to_string()])].into();
            let err = only_packages(plan_full_upgrade(&s, |_| true), &s, &picks).unwrap_err();
            assert!(err.to_string().contains("partial upgrade"), "{err}");
        }
    }

    #[test]
    fn a_rebuild_is_the_helpers_own_and_never_under_sudo() {
        let plan = plan_rebuild(aur::AurHelper::Paru, &["foo".into()]);
        assert_eq!(plan.steps[0].command, ["paru", "-S", "--rebuild", "foo"]);
        assert!(!plan.requires_sudo());
        assert!(plan.steps[0].pacman_db, "it waits for the database lock");
    }

    #[test]
    fn cached_downgrades_never_change_the_update_plan() {
        let mut s = scan();
        let before = plan_full_upgrade(&s, |_| true);
        s.cached_archives = Some(vec!["linux-1-1-any.pkg.tar.zst".into()]);
        assert_eq!(plan_full_upgrade(&s, |_| true), before);
        assert!(
            before
                .steps
                .iter()
                .all(|step| !step.command.iter().any(|arg| arg == "-U"))
        );
    }

    #[test]
    fn an_unscanned_flatpak_updates_both_installations() {
        // `paclens update` looked nothing up, so neither scope can be ruled out.
        let mut s = scan();
        s.sources[1].last_scanned = None;
        let plan = plan_full_upgrade(&s, |id| id == &SourceId::flatpak());
        assert_eq!(plan.steps.len(), 2);
        assert!(plan.requires_sudo(), "the system half asks for root");
    }

    #[test]
    fn a_scanned_empty_system_installation_gets_no_step() {
        // Listed, and nothing lives in the system installation: asking for
        // root to update it would be a password prompt for nothing.
        let plan = plan_full_upgrade(&scan(), |id| id == &SourceId::flatpak());
        assert!(plan.steps.iter().all(|s| !s.privileged), "{plan:?}");
    }

    fn flatpak_pkg(name: &str, scope: FlatpakScope) -> crate::model::Package {
        crate::model::Package {
            installation: None,
            flatpak_ref: None,
            repo_version: None,
            name: name.to_string(),
            version: "1".to_string(),
            source_id: SourceId::flatpak(),
            install_reason: crate::model::InstallReason::Unknown,
            size_bytes: None,
            description: None,
            depends_on: Vec::new(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: Vec::new(),
            runtime: false,
            scope: Some(scope),
            foreign: false,
            signed: false,
            packager: None,
        }
    }

    /// pacman (2 updates) and flatpak (1 update, a user-scope app).
    fn scan() -> ScanResult {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: vec![
                source(SourceId::pacman(), SourceKind::Pacman, true),
                source(SourceId::flatpak(), SourceKind::Flatpak, true),
            ],
            packages: vec![flatpak_pkg("org.gimp.GIMP", FlatpakScope::User)],
            updates: vec![
                upd("linux", SourceId::pacman()),
                upd("firefox", SourceId::pacman()),
                upd("org.gimp.GIMP", SourceId::flatpak()),
            ],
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

    fn enable_all(_: &SourceId) -> bool {
        true
    }

    /// A scan with one pending AUR update, driven by `helper`.
    fn aur_scan(helper: Option<crate::providers::aur::AurHelper>) -> ScanResult {
        use crate::providers::aur::HelperChoice;
        let helper = match helper {
            Some(h) => HelperChoice::Detected(h),
            None => HelperChoice::None,
        };
        let mut scan = scan();
        scan.sources
            .push(source(SourceId::aur(), SourceKind::Aur, true));
        scan.updates.push(upd("timr-bin", SourceId::aur()));
        scan.aur_helper = helper;
        scan
    }

    fn aur_step(plan: &ActionPlan) -> Option<ActionStep> {
        plan.steps
            .iter()
            .find(|s| s.source_id == SourceId::aur())
            .cloned()
    }

    #[test]
    fn the_aur_step_uses_the_helper_the_scan_recorded() {
        use crate::providers::aur::AurHelper;
        for (helper, bin) in [
            (AurHelper::Paru, "paru"),
            (AurHelper::Yay, "yay"),
            (AurHelper::Pikaur, "pikaur"),
        ] {
            let plan = plan_full_upgrade(&aur_scan(Some(helper)), enable_all);
            let step = aur_step(&plan).expect("aur step");
            assert_eq!(step.command, vec![bin, "-Syu"], "helper {bin}");
            assert_eq!(step.targets, vec!["timr-bin"]);
        }
    }

    #[test]
    fn no_recorded_helper_means_no_aur_step_rather_than_a_guess() {
        // The scan found no helper. Defaulting to paru here would put a
        // command in front of the user for a binary they do not have.
        let plan = plan_full_upgrade(&aur_scan(None), enable_all);
        assert!(aur_step(&plan).is_none());
        // The other sources are unaffected — one bad source never aborts the rest.
        assert_eq!(plan.source_count(), 2);
    }

    #[test]
    fn the_aur_step_is_never_privileged() {
        use crate::providers::aur::AurHelper;
        for helper in AurHelper::ALL {
            let plan = plan_full_upgrade(&aur_scan(Some(helper)), |id| id == &SourceId::aur());
            assert_eq!(plan.source_count(), 1);
            assert!(
                !plan.requires_sudo(),
                "{} must self-elevate, never be run under sudo",
                helper.bin()
            );
        }
    }

    #[test]
    fn one_step_per_enabled_source_with_updates() {
        let plan = plan_full_upgrade(&scan(), enable_all);
        // pacman + flatpak-user have updates; flatpak-system has none → 2 steps.
        assert_eq!(plan.source_count(), 2);
        assert_eq!(plan.steps.iter().map(|s| s.targets.len()).sum::<usize>(), 3);
        assert_eq!(plan.steps[0].source_id, SourceId::pacman());
        assert_eq!(plan.steps[0].targets, vec!["linux", "firefox"]);
        assert_eq!(plan.steps[0].command, vec!["pacman", "-Syu"]);
        assert_eq!(plan.steps[1].source_id, SourceId::flatpak());
        assert_eq!(plan.steps[1].targets, vec!["org.gimp.GIMP"]);
        assert_eq!(
            plan.steps[1].command,
            vec!["flatpak", "update", "--user", "--noninteractive"]
        );
        assert_eq!(plan.steps[0].kind, ActionKind::Update);
    }

    #[test]
    fn a_cargo_step_is_never_privileged() {
        // Everything cargo installs lives under $HOME. This is the first
        // source whose steps are unprivileged by nature rather than by the
        // helper self-elevating, and the old id-sniffing rule would have
        // wrapped it in sudo (design §13, 2026-09-07).
        let mut s = scan();
        s.sources
            .push(source(SourceId::cargo(), SourceKind::Cargo, true));
        s.updates.push(upd("ripgrep", SourceId::cargo()));
        let plan = plan_full_upgrade(&s, |id| id == &SourceId::cargo());
        assert_eq!(plan.steps.len(), 1);
        let step = &plan.steps[0];
        assert!(!step.privileged, "cargo must never run under sudo");
        assert_eq!(step.command, ["cargo", "install-update", "-a"]);
        assert!(!plan.requires_sudo());
    }

    #[test]
    fn every_step_declares_its_own_privilege() {
        // The planner is where privilege is decided now (design §13,
        // 2026-09-07). Each step says so on its own, rather than the executor
        // recognising an id and guessing.
        let plan = plan_full_upgrade(&scan(), enable_all);
        for step in &plan.steps {
            let expected = match (step.source_id.as_str(), step.command.get(2)) {
                ("pacman", _) => true,
                // The helper self-elevates after building as the user.
                ("aur", _) => false,
                ("flatpak", Some(flag)) => flag == "--system",
                ("cargo", _) => false,
                other => panic!("unexpected step in the plan: {other:?}"),
            };
            assert_eq!(
                step.privileged, expected,
                "{} declared the wrong privilege",
                step.source_id
            );
        }
        assert_eq!(
            plan.requires_sudo(),
            plan.steps.iter().any(|s| s.privileged),
            "the plan-level flag must agree with its steps"
        );
    }

    #[test]
    fn only_pacman_and_the_helper_take_the_db_lock() {
        // Declared like privilege (#5): the helper's install is a pacman -U.
        let plan = plan_full_upgrade(&scan(), enable_all);
        for step in &plan.steps {
            let expected = matches!(step.source_id.as_str(), "pacman" | "aur");
            assert_eq!(step.pacman_db, expected, "{}", step.label);
        }
        assert!(plan.steps.iter().any(|s| s.pacman_db));
    }

    #[test]
    fn pacman_in_the_plan_requires_sudo() {
        assert!(plan_full_upgrade(&scan(), enable_all).requires_sudo());
    }

    #[test]
    fn flatpak_user_only_does_not_require_sudo() {
        let plan = plan_full_upgrade(&scan(), |id| id == &SourceId::flatpak());
        assert_eq!(plan.source_count(), 1);
        assert!(!plan.requires_sudo());
    }

    #[test]
    fn named_flatpak_updates_target_each_installation_once() {
        let mut s = scan();
        let mut app = flatpak_pkg("org.office.App", FlatpakScope::System);
        app.installation = Some("office".into());
        s.packages.push(app.clone());
        app.flatpak_ref = Some("org.office.App/x86_64/beta".into());
        s.packages.push(app);
        s.updates.push(upd("org.office.App", SourceId::flatpak()));
        let plan = plan_full_upgrade(&s, |id| id == &SourceId::flatpak());
        assert_eq!(plan.steps.len(), 2);
        let step = &plan.steps[1];
        assert_eq!(
            step.command,
            [
                "flatpak",
                "update",
                "--installation=office",
                "--noninteractive"
            ]
        );
        assert!(step.privileged);
        assert_eq!(step.targets, ["org.office.App"]);
        assert_eq!(step.label, "flatpak · office");
        assert_eq!(plan.steps[0].targets, ["org.gimp.GIMP"]);
    }
    #[test]
    fn flatpak_system_with_updates_requires_sudo() {
        // One source, two installations: the scope comes from the installed
        // package, and only the system half asks for root.
        let mut s = scan();
        s.packages
            .push(flatpak_pkg("org.sys.App", FlatpakScope::System));
        s.updates.push(upd("org.sys.App", SourceId::flatpak()));
        let plan = plan_full_upgrade(&s, |id| id == &SourceId::flatpak());
        assert_eq!(plan.source_count(), 1, "still one source");
        assert_eq!(plan.steps.len(), 2, "one step per installation with work");
        assert!(plan.requires_sudo());

        let user = &plan.steps[0];
        assert_eq!(
            user.command,
            vec!["flatpak", "update", "--user", "--noninteractive"]
        );
        assert!(!user.privileged, "the user installation needs no root");
        assert_eq!(user.targets, vec!["org.gimp.GIMP"]);

        let system = &plan.steps[1];
        assert_eq!(
            system.command,
            vec!["flatpak", "update", "--system", "--noninteractive"]
        );
        assert!(system.privileged);
        assert_eq!(system.targets, vec!["org.sys.App"]);
    }

    #[test]
    fn a_flatpak_update_the_scan_cannot_place_stays_in_the_plan() {
        // A stale cache can hold an update whose package is not in the scan.
        // Dropping it would leave the plan showing fewer packages than the
        // dashboard counted; it falls to the unprivileged half instead.
        let mut s = scan();
        s.updates.push(upd("org.ghost.App", SourceId::flatpak()));
        let plan = plan_full_upgrade(&s, |id| id == &SourceId::flatpak());
        assert_eq!(plan.steps.len(), 1);
        assert!(!plan.steps[0].privileged);
        assert!(plan.steps[0].targets.contains(&"org.ghost.App".to_string()));
    }

    #[test]
    fn an_app_installed_in_both_installations_updates_in_both() {
        let mut s = scan();
        s.packages
            .push(flatpak_pkg("org.gimp.GIMP", FlatpakScope::System));
        let mut branch = flatpak_pkg("org.gimp.GIMP", FlatpakScope::User);
        branch.flatpak_ref = Some("org.gimp.GIMP/x86_64/beta".into());
        s.packages.push(branch);
        let plan = plan_full_upgrade(&s, |id| id == &SourceId::flatpak());
        assert_eq!(plan.steps.len(), 2, "both installations hold it");
        assert!(plan.steps.iter().all(|s| s.targets == ["org.gimp.GIMP"]));
    }

    #[test]
    fn predicate_excludes_a_source() {
        let plan = plan_full_upgrade(&scan(), |id| id != &SourceId::pacman());
        assert_eq!(plan.source_count(), 1);
        assert_eq!(plan.steps[0].source_id, SourceId::flatpak());
        assert!(!plan.requires_sudo());
    }

    #[test]
    fn unavailable_source_is_skipped_even_with_updates() {
        let mut s = scan();
        s.sources[0].available = false; // pacman unavailable
        let plan = plan_full_upgrade(&s, enable_all);
        assert_eq!(plan.source_count(), 1);
        assert_eq!(plan.steps[0].source_id, SourceId::flatpak());
    }

    #[test]
    fn empty_scan_yields_an_empty_plan() {
        let empty = ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: Vec::new(),
            packages: Vec::new(),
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
        };
        let plan = plan_full_upgrade(&empty, enable_all);
        assert!(plan.is_empty());
        assert!(!plan.requires_sudo());
        assert!(plan.steps.iter().all(|s| s.targets.is_empty()));
    }

    // --- migration plans ---
    use crate::model::{Confidence, MatchMethod, PackageRef, Tradeoff};

    fn candidate() -> OverlapCandidate {
        OverlapCandidate {
            display_name: "Firefox".to_string(),
            native_package: Some(PackageRef {
                installation: None,
                flatpak_ref: None,
                scope: None,
                name: "firefox".to_string(),
                version: "141.0-1".to_string(),
                source_id: SourceId::pacman(),
            }),
            flatpak_app: Some(PackageRef {
                installation: Some("user".into()),
                flatpak_ref: Some("org.mozilla.firefox/x86_64/stable".into()),
                scope: Some(FlatpakScope::User),
                name: "org.mozilla.firefox".to_string(),
                version: "141.0".to_string(),
                source_id: SourceId::flatpak(),
            }),
            match_method: MatchMethod::KnownMap,
            confidence: Confidence::Confirmed,
            tradeoff: Tradeoff::default(),
        }
    }

    fn mapping(
        kind: PathKind,
        native: &str,
        flatpak: &str,
        native_bytes: Option<u64>,
        flatpak_bytes: Option<u64>,
    ) -> PathMapping {
        PathMapping {
            kind,
            native: native.to_string(),
            flatpak: flatpak.to_string(),
            native_bytes,
            flatpak_bytes,
            confidence: Confidence::Confirmed,
        }
    }

    fn report(direction: Direction, mappings: Vec<PathMapping>) -> MigrationReport {
        MigrationReport {
            display_name: "Firefox".to_string(),
            direction,
            confidence: Confidence::Confirmed,
            mappings,
            warnings: Vec::new(),
        }
    }

    fn commands(plan: &ActionPlan) -> Vec<String> {
        plan.steps.iter().map(|s| s.command.join(" ")).collect()
    }

    #[test]
    fn migration_plan_backs_up_then_copies_with_absolute_paths() {
        let r = report(
            Direction::ToFlatpak,
            vec![
                // Target exists → must be backed up before the copy.
                mapping(
                    PathKind::Profile,
                    "~/.mozilla",
                    "~/.var/app/org.mozilla.firefox/.mozilla",
                    Some(1_000),
                    Some(500),
                ),
                // Cache: never copied, never backed up.
                mapping(
                    PathKind::Cache,
                    "~/.cache/firefox",
                    "~/.var/app/org.mozilla.firefox/cache/firefox",
                    Some(200),
                    None,
                ),
            ],
        );
        let plan = plan_migration(
            &r,
            &candidate(),
            Path::new("/home/t"),
            Path::new("/home/t/.local/share/paclens/backups/firefox/20260714-120000"),
        );
        assert!(!plan.requires_sudo());
        assert!(plan.steps.iter().all(|s| s.kind == ActionKind::Migrate));
        assert!(
            plan.steps
                .iter()
                .all(|s| s.source_id == SourceId::flatpak()),
            "copy steps belong to the target side"
        );
        let cmds = commands(&plan);
        assert_eq!(
            cmds,
            vec![
                "mkdir -p /home/t/.local/share/paclens/backups/firefox",
                "mkdir -m 700 /home/t/.local/share/paclens/backups/firefox/20260714-120000",
                "cp -aT /home/t/.var/app/org.mozilla.firefox/.mozilla \
                 /home/t/.local/share/paclens/backups/firefox/20260714-120000/0-.mozilla",
                "mkdir -p /home/t/.var/app/org.mozilla.firefox",
                "cp -aT /home/t/.mozilla /home/t/.var/app/org.mozilla.firefox/.mozilla",
            ],
            "{cmds:?}"
        );
        // No rm anywhere, ever.
        assert!(cmds.iter().all(|c| !c.contains("rm ")), "{cmds:?}");
    }

    #[test]
    fn migration_claims_backup_once_and_never_merges_into_an_unexpected_target()
    -> anyhow::Result<()> {
        use crate::executor::{InteractiveRunner, UpdateLog, execute};
        use std::fs;
        let home = std::env::temp_dir().join(format!("paclens-copy-{}", std::process::id()));
        fs::create_dir(&home)?;
        let source = home.join("source");
        let target = home.join("target");
        let backup = home.join("backups/one");
        let plan = |bytes| {
            plan_migration(
                &report(
                    Direction::ToFlatpak,
                    vec![mapping(
                        PathKind::Profile,
                        "~/source",
                        "~/target",
                        Some(1),
                        bytes,
                    )],
                ),
                &candidate(),
                &home,
                &backup,
            )
        };
        let fresh = plan(None);
        let existing = plan(Some(1));
        assert!(!backup.exists() && !target.exists());
        fs::create_dir(&source)?;
        fs::create_dir(&target)?;
        fs::write(source.join("data"), "new")?;
        fs::write(target.join("data"), "old")?;
        let mut log = UpdateLog::open_in(&home.join("logs"))?;
        let mut run = |plan| execute(plan, &InteractiveRunner, &mut log, None);
        assert_eq!(run(&fresh).failed(), 1);
        assert_eq!(fs::read_to_string(target.join("data"))?, "old");
        assert_eq!(run(&existing).succeeded(), existing.steps.len());
        assert_eq!(fs::read_to_string(target.join("data"))?, "new");
        fs::write(source.join("data"), "later")?;
        fs::write(target.join("other"), "unrelated")?;
        for _ in 0..2 {
            let result = run(&existing);
            assert_eq!((result.failed(), result.executed()), (1, 2));
            assert_eq!(fs::read_to_string(backup.join("0-target/data"))?, "old");
            assert!(!backup.join("0-target/other").exists());
            assert_eq!(fs::read_to_string(target.join("data"))?, "new");
        }
        use std::os::unix::fs::PermissionsExt;
        fs::rename(&target, home.join("previous"))?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o750))?;
        assert_eq!(run(&fresh).succeeded(), fresh.steps.len());
        assert_eq!(fs::metadata(&target)?.permissions().mode() & 0o777, 0o750);
        assert_eq!(fs::read_to_string(target.join("data"))?, "later");
        fs::remove_dir_all(home)?;
        Ok(())
    }

    #[test]
    fn migration_plan_skips_backup_when_no_target_exists() {
        let r = report(
            Direction::ToFlatpak,
            vec![mapping(
                PathKind::Config,
                "~/.config/vlc",
                "~/.var/app/org.videolan.VLC/config/vlc",
                Some(1_000),
                None,
            )],
        );
        let plan = plan_migration(&r, &candidate(), Path::new("/home/t"), Path::new("/b"));
        assert!(!migration_has_backup(&r));
        let cmds = commands(&plan);
        assert_eq!(
            cmds,
            vec![
                "mkdir -p /home/t/.var/app/org.videolan.VLC/config",
                "mkdir -m 700 /home/t/.var/app/org.videolan.VLC/config/vlc",
                "cp -aT /home/t/.config/vlc /home/t/.var/app/org.videolan.VLC/config/vlc",
            ],
            "{cmds:?}"
        );
    }

    #[test]
    fn migration_plan_to_native_swaps_endpoints() {
        let r = report(
            Direction::ToNative,
            vec![mapping(
                PathKind::Config,
                "~/.config/vlc",
                "~/.var/app/org.videolan.VLC/config/vlc",
                None,
                Some(2_000),
            )],
        );
        let plan = plan_migration(&r, &candidate(), Path::new("/home/t"), Path::new("/b"));
        assert!(
            plan.steps.iter().all(|s| s.source_id == SourceId::pacman()),
            "target side is native now"
        );
        assert!(commands(&plan).contains(
            &"cp -aT /home/t/.var/app/org.videolan.VLC/config/vlc /home/t/.config/vlc".to_string()
        ));
    }

    fn why_detail(pkg: &Package, verdict: Verdict, confidence: Confidence) -> WhyDetail {
        let scan = scan();
        let graph = crate::analyzer::DepGraph::build(&scan);
        match crate::analyzer::why_package(&scan, &graph, pkg, 1) {
            crate::analyzer::WhyReport::Found(d) => WhyDetail {
                verdict,
                confidence,
                ..d
            },
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_package_is_removed_only_when_nothing_certainly_needs_it() {
        let mut p = flatpak_pkg("foo", FlatpakScope::User);
        p.source_id = SourceId::pacman();
        let sure = |p: &Package| why_detail(p, Verdict::LikelySafe, Confidence::Confirmed);

        let step = plan_remove(&sure(&p), &p).unwrap().steps.remove(0);
        assert_eq!(step.command, ["pacman", "-Rns", "foo"]);
        assert!(step.privileged && step.interactive && step.pacman_db);

        for (verdict, confidence) in [
            (Verdict::Unclear, Confidence::Unknown),
            (Verdict::LikelySafe, Confidence::Inferred),
            (Verdict::LikelySafe, Confidence::Unknown),
            (Verdict::IsADependency, Confidence::Unknown),
        ] {
            let why = why_detail(&p, verdict, confidence);
            let err = plan_remove(&why, &p).unwrap_err();
            assert!(err.contains("cannot tell"), "{err}");
        }
        let mut why = why_detail(&p, Verdict::IsADependency, Confidence::Confirmed);
        why.required_by = vec!["bar".into(), "baz".into(), "qux".into()];
        let err = plan_remove(&why, &p).unwrap_err();
        assert_eq!(err, "foo stays: needed by bar and 2 more");

        for name in ["base", "linux", "linux-zen", "linux-firmware", "grub"] {
            p.name = name.into();
            let err = plan_remove(&sure(&p), &p).unwrap_err();
            assert!(err.contains("may not start"), "{err}");
        }
        p.source_id = SourceId::cargo();
        assert!(plan_remove(&sure(&p), &p).is_err());
    }

    #[test]
    fn a_flatpak_app_is_removed_by_its_exact_ref() {
        let mut p = flatpak_pkg("org.x.App", FlatpakScope::User);
        p.installation = Some("user".into());
        p.flatpak_ref = Some("org.x.App/x86_64/stable".into());
        let why = why_detail(&p, Verdict::LikelySafe, Confidence::Confirmed);
        let step = plan_remove(&why, &p).unwrap().steps.remove(0);
        assert_eq!(
            step.command,
            [
                "flatpak",
                "uninstall",
                "--user",
                "app/org.x.App/x86_64/stable"
            ]
        );
        assert!(!step.privileged && !step.pacman_db);
        p.flatpak_ref = None;
        assert!(plan_remove(&why, &p).is_err());
    }

    #[test]
    fn a_cache_clean_runs_the_command_the_figure_was_measured_for() {
        let mut sizes = CacheSizes {
            pacman_cache_reclaimable_bytes: Some(5),
            paccache: "paccache -rk2 && paccache -ruk0".into(),
            ..CacheSizes::default()
        };
        let plan = plan_clean_pacman(&sizes).unwrap();
        assert_eq!(commands(&plan), ["paccache -rk2", "paccache -ruk0"]);
        assert!(plan.steps.iter().all(|s| s.privileged && s.pacman_db));
        for none in [Some(0), None] {
            sizes.pacman_cache_reclaimable_bytes = none;
            assert!(plan_clean_pacman(&sizes).is_none());
        }
        sizes.pacman_cache_reclaimable_bytes = Some(5);
        for edited in [
            "",
            "sh -c id",
            "paccache -rk",
            "paccache -rk3 -c /etc",
            "paccache -rk3 && rm -rf /",
            "/tmp/paccache -rk3",
        ] {
            sizes.paccache = edited.into();
            assert!(plan_clean_pacman(&sizes).is_none(), "{edited:?}");
        }
        let step = plan_clean_aur(aur::AurHelper::Paru).steps.remove(0);
        assert_eq!(step.command, ["paru", "-Sc", "--aur"]);
        assert!(!step.privileged, "a helper never runs under sudo");
    }

    #[test]
    fn migration_plan_is_empty_when_nothing_is_actionable() {
        // Only a cache pair, and a pair whose from-side is missing.
        let r = report(
            Direction::ToFlatpak,
            vec![
                mapping(
                    PathKind::Cache,
                    "~/.cache/x",
                    "~/.var/app/id/cache/x",
                    Some(1),
                    None,
                ),
                mapping(
                    PathKind::Config,
                    "~/.config/x",
                    "~/.var/app/id/config/x",
                    None,
                    Some(1),
                ),
            ],
        );
        let plan = plan_migration(&r, &candidate(), Path::new("/h"), Path::new("/b"));
        assert!(plan.is_empty());
    }

    #[test]
    fn rollback_restores_backed_up_targets_and_removes_fresh_ones() {
        let r = report(
            Direction::ToFlatpak,
            vec![
                mapping(
                    PathKind::Profile,
                    "~/.mozilla",
                    "~/.var/app/org.mozilla.firefox/.mozilla",
                    Some(1_000),
                    Some(500),
                ),
                mapping(
                    PathKind::Config,
                    "~/.config/firefox",
                    "~/.var/app/org.mozilla.firefox/config/firefox",
                    Some(10),
                    None,
                ),
            ],
        );
        let lines = rollback_lines(&r, Path::new("/h/me"), Path::new("/backups/ff/1"));
        assert_eq!(
            lines,
            vec![
                "rm -rf /h/me/.var/app/org.mozilla.firefox/.mozilla && \
                 cp -aT /backups/ff/1/0-.mozilla /h/me/.var/app/org.mozilla.firefox/.mozilla",
                "rm -rf /h/me/.var/app/org.mozilla.firefox/config/firefox",
            ],
            "{lines:?}"
        );
        let spaced = mapping(PathKind::Config, "~/a", "~/.config/Foo Bar", Some(1), None);
        let r = report(Direction::ToFlatpak, vec![spaced]);
        let lines = rollback_lines(&r, Path::new("/h/me"), Path::new("/b"));
        assert_eq!(lines, ["rm -rf '/h/me/.config/Foo Bar'"]);
    }

    fn found(source: SourceId, name: &str, repo: &str) -> crate::providers::search::Hit {
        crate::providers::search::Hit {
            source,
            name: name.into(),
            title: None,
            version: "1".into(),
            description: String::new(),
            repo: repo.into(),
            scope: None,
            installed: false,
            aur: None,
        }
    }

    fn installs(
        picks: &[crate::providers::search::Hit],
        context: &InstallContext,
    ) -> Vec<(String, bool, bool)> {
        let plan = plan_install(picks, context).unwrap();
        plan.steps
            .iter()
            .map(|s| (s.command.join(" "), s.privileged, s.interactive))
            .collect()
    }

    #[test]
    fn each_tool_installs_its_own() {
        let context = InstallContext {
            helper: Some(aur::AurHelper::Paru),
            npm_prefix: Some("/home/me/.npm".into()),
            upgrade: false,
        };
        let mut yours = found(SourceId::flatpak(), "org.a.B", "own");
        yours.scope = Some(crate::model::FlatpakScope::User);
        let mut system = found(SourceId::flatpak(), "org.c.D", "flathub");
        system.scope = Some(crate::model::FlatpakScope::System);
        let picks = [
            found(SourceId::aur(), "paru", "aur"),
            found(SourceId::pacman(), "fd", "extra"),
            found(SourceId::pacman(), "zlib", "core"),
            yours,
            system,
            found(SourceId::cargo(), "bat", "crates.io"),
            found(SourceId::uv(), "ruff", "pypi"),
            found(SourceId::uv(), "black", "pypi"),
            found(SourceId::npm(), "@a/b", "npm"),
        ];
        let step = |command: &str, root, asks| (command.to_string(), root, asks);
        assert_eq!(
            installs(&picks, &context),
            [
                step("pacman -S extra/fd core/zlib", true, true),
                // Never under sudo: the helper asks for it itself.
                step("paru -S aur/paru", false, true),
                step("flatpak install --system flathub org.c.D", true, true),
                // From here on sudo is locked again.
                step("flatpak install --user own org.a.B", false, true),
                step("cargo install bat", false, false),
                step("uv tool install ruff", false, false),
                step("uv tool install black", false, false),
                step("npm install -g --prefix /home/me/.npm @a/b", false, false),
            ]
        );
    }

    /// Design §3: nothing ahead of the rest of the system.
    #[test]
    fn with_updates_pending_the_system_goes_first() {
        let context = InstallContext {
            helper: Some(aur::AurHelper::Yay),
            upgrade: true,
            ..Default::default()
        };
        let aur = found(SourceId::aur(), "x", "aur");
        let repo = found(SourceId::pacman(), "fd", "extra");
        let commands = |picks: &[_]| -> Vec<String> {
            let steps = installs(picks, &context).into_iter();
            steps.map(|(command, ..)| command).collect()
        };
        assert_eq!(
            commands(std::slice::from_ref(&aur)),
            ["pacman -Syu", "yay -S aur/x"]
        );
        assert_eq!(
            commands(&[aur, repo]),
            ["pacman -Syu extra/fd", "yay -S aur/x"]
        );
        // A failed update holds the helper back, as in an update (#85).
        let plan = plan_install(&[found(SourceId::aur(), "x", "aur")], &context).unwrap();
        assert!(plan.steps.iter().all(|s| s.pacman_db));
    }

    #[test]
    fn an_install_that_cannot_work_says_why() {
        let none = InstallContext::default();
        for (hit, why) in [
            (found(SourceId::aur(), "x", "aur"), "AUR helper"),
            (found(SourceId::npm(), "x", "npm"), "not yours"),
            (found(SourceId::flatpak(), "x", "flathub"), "installation"),
            (found(SourceId::fwupd(), "x", "x"), "cannot install"),
        ] {
            let err = plan_install(&[hit], &none).unwrap_err();
            assert!(err.contains(why), "{err}");
        }
    }

    /// [`plan_removal`] on a scan that holds both sides of `c`.
    fn removal(r: &MigrationReport, c: &OverlapCandidate) -> Result<ActionPlan, String> {
        removal_with(r, c, |_| {})
    }

    fn removal_with(
        r: &MigrationReport,
        c: &OverlapCandidate,
        change: impl FnOnce(&mut ScanResult),
    ) -> Result<ActionPlan, String> {
        let mut scan = scan();
        scan.packages = [&c.native_package, &c.flatpak_app]
            .into_iter()
            .flatten()
            .map(|side| {
                let mut p = flatpak_pkg(&side.name, FlatpakScope::User);
                p.source_id = side.source_id.clone();
                p.scope = side.scope;
                p.installation = side.installation.clone();
                p.flatpak_ref = side.flatpak_ref.clone();
                p.install_reason = crate::model::InstallReason::Explicit;
                p
            })
            .collect();
        change(&mut scan);
        plan_removal(r, c, &scan, &DepGraph::build(&scan), 5)
    }

    #[test]
    fn a_source_side_something_needs_stays() {
        let r = report(Direction::ToFlatpak, Vec::new());
        let err = removal_with(&r, &candidate(), |scan| {
            let mut user = scan.packages[0].clone();
            user.name = "firefox-theme".into();
            user.depends_on = vec!["firefox".into()];
            scan.packages.push(user);
        })
        .unwrap_err();
        assert_eq!(err, "firefox stays: needed by firefox-theme");
        let gone = removal_with(&r, &candidate(), |scan| scan.packages.clear());
        assert!(gone.is_err());
    }

    #[test]
    fn removal_plan_to_flatpak_removes_native_via_sudo_pacman() {
        let r = report(Direction::ToFlatpak, Vec::new());
        let plan = removal(&r, &candidate()).expect("plan");
        assert!(plan.requires_sudo());
        let step = &plan.steps[0];
        assert_eq!(step.kind, ActionKind::Remove);
        assert_eq!(step.source_id, SourceId::pacman());
        assert_eq!(step.command, vec!["pacman", "-Rns", "firefox"]);
        // Kind Remove keeps the source-based privilege rule.
        assert!(step.privileged);
    }

    #[test]
    fn removal_plan_to_native_uninstalls_the_flatpak_unprivileged() {
        let r = report(Direction::ToNative, Vec::new());
        let plan = removal(&r, &candidate()).expect("plan");
        assert!(!plan.requires_sudo());
        let step = &plan.steps[0];
        assert_eq!(step.source_id, SourceId::flatpak());
        assert_eq!(
            step.command,
            vec![
                "flatpak",
                "uninstall",
                "--user",
                "app/org.mozilla.firefox/x86_64/stable"
            ]
        );
        assert!(!step.privileged);
    }

    #[test]
    fn removal_plan_system_flatpak_is_privileged() {
        // The scope flag follows the package, not the source id — there is
        // one flatpak id and it cannot answer this.
        let mut c = candidate();
        let app = c.flatpak_app.as_mut().unwrap();
        app.scope = Some(FlatpakScope::System);
        app.installation = Some("system".into());
        let r = report(Direction::ToNative, Vec::new());
        let plan = removal(&r, &c).expect("plan");
        assert!(plan.requires_sudo());
        assert!(plan.steps[0].privileged);
        assert_eq!(plan.steps[0].command[2], "--system");
        c.flatpak_app.as_mut().unwrap().installation = Some("office".into());
        assert_eq!(
            removal(&r, &c).unwrap().steps[0].command[2],
            "--installation=office"
        );
        c.flatpak_app.as_mut().unwrap().installation = None;
        assert!(removal(&r, &c).is_err());
        c = candidate();
        c.flatpak_app.as_mut().unwrap().flatpak_ref = None;
        assert!(removal(&r, &c).is_err());
    }

    #[test]
    fn removal_plan_missing_side_is_none() {
        let mut c = candidate();
        c.native_package = None;
        let r = report(Direction::ToFlatpak, Vec::new());
        assert!(removal(&r, &c).is_err());
    }

    /// The split `--parallel` runs on, declared per step and never read out
    /// of the source id — the same rule as `privileged` (design §13,
    /// 2026-09-07), with the same failure mode if it breaks: a pacman prompt
    /// handed to a thread with no terminal hangs the whole run.
    #[test]
    fn only_the_sources_that_ask_questions_own_the_terminal() {
        let mut s = scan();
        s.sources
            .push(source(SourceId::aur(), SourceKind::Aur, true));
        s.sources
            .push(source(SourceId::cargo(), SourceKind::Cargo, true));
        s.sources[1].last_scanned = None; // both flatpak scopes
        let plan = plan_full_upgrade(&s, enable_all);

        let owns = |label: &str| {
            plan.steps
                .iter()
                .find(|st| st.label == label)
                .map(|st| st.interactive)
        };
        assert_eq!(owns("pacman"), Some(true), "-Syu asks about conflicts");
        assert_eq!(owns("aur"), Some(true), "a helper shows diffs and asks");
        assert_eq!(owns("cargo"), Some(false));
        assert_eq!(owns("flatpak · user"), Some(false));
        assert_eq!(owns("flatpak · system"), Some(false));
    }

    #[test]
    fn migrate_steps_never_ask_for_privilege() {
        // Even with a pacman source id, a Migrate step stays unprivileged.
        let step = ActionStep {
            label: "pacman".to_string(),
            source_id: SourceId::pacman(),
            kind: ActionKind::Migrate,
            targets: vec!["~/.config/x".to_string()],
            command: vec!["cp".to_string()],
            privileged: false,
            interactive: false,
            pacman_db: false,
            after: None,
        };
        assert!(!step.privileged);
        assert_eq!(crate::executor::skip_reason(&step, None), None);
    }

    #[test]
    fn only_cargo_waits_for_another_source_and_it_is_rustup() {
        let mut scan = scan();
        for kind in [SourceKind::Cargo, SourceKind::Rustup] {
            let id = SourceId(format!("{kind:?}").to_lowercase());
            scan.sources.retain(|s| s.id != id);
            let mut source = scan.sources[0].clone();
            (source.id, source.kind, source.available) = (id, kind, true);
            scan.sources.push(source);
        }
        let plan = plan_full_upgrade(&scan, |_| true);
        let waits: Vec<_> = plan
            .steps
            .iter()
            .filter_map(|s| Some((s.source_id.as_str(), s.after.as_ref()?.as_str())))
            .collect();
        assert_eq!(waits, [("cargo", "rustup")]);
    }
}
