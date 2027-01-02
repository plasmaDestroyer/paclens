//! `checkupdates` syncs a copy of the database; `pacman -Qu` may miss updates on a stale one.

use std::collections::HashMap;

use crate::model::{InstallReason, Package, PendingUpdate, SourceId};

use super::{CommandRunner, ProviderError};

pub const PACMAN_BIN: &str = "pacman";
pub const CHECKUPDATES_BIN: &str = "checkupdates";

/// No `--noconfirm`: it would answer conflict questions silently.
pub fn update_command() -> Vec<String> {
    vec![PACMAN_BIN.to_string(), "-Syu".to_string()]
}

/// With any pending, a single package would be installed ahead of the rest.
pub fn pending(runner: &dyn CommandRunner) -> anyhow::Result<usize> {
    let out = runner.run("pacman", &["-Qu"])?;
    // 1 with no output: nothing to upgrade. Anything else is no answer.
    let none = out.exit_code == 1 && out.stdout.is_empty() && out.stderr.is_empty();
    anyhow::ensure!(
        out.exit_code == 0 || none,
        "cannot tell whether updates are pending: pacman -Qu, exit {} {}",
        out.exit_code,
        out.stderr.trim()
    );
    let ignored = |l: &&str| l.ends_with(']');
    Ok(out.stdout.lines().filter(|l| !ignored(l)).count())
}

/// `(path, package)` for the paths a package owns, and whether every path got an answer.
pub fn owners(
    runner: &dyn CommandRunner,
    paths: &[String],
) -> std::io::Result<(Vec<(String, String)>, bool)> {
    let args: Vec<&str> = std::iter::once("-Qo")
        .chain(paths.iter().map(String::as_str))
        .collect();
    let out = runner.run(PACMAN_BIN, &args)?;
    Ok(parse_owners(paths, &out.stdout, &out.stderr, out.exit_code))
}

/// `pacman -Qo` counts unowned paths in its exit status, so a non-zero one can be complete.
fn parse_owners(
    paths: &[String],
    stdout: &str,
    stderr: &str,
    code: i32,
) -> (Vec<(String, String)>, bool) {
    let mut pending: std::collections::HashSet<_> = paths.iter().map(String::as_str).collect();
    let mut owners = Vec::new();
    for line in stdout.lines() {
        if let Some((path, rest)) = line.rsplit_once(" is owned by ")
            && let path = path.trim_end_matches('/')
            && let Some((pkg, version)) = rest.split_once(' ')
            && !pkg.is_empty()
            && !version.is_empty()
            && pending.remove(path)
        {
            owners.push((path.to_owned(), pkg.to_owned()));
        }
    }
    let mut unowned = 0;
    for line in stderr.lines() {
        if let Some(path) = line.strip_prefix("error: No package owns ")
            && pending.remove(path)
        {
            unowned += 1;
        } else if !line.is_empty() {
            return (owners, false);
        }
    }
    (owners, pending.is_empty() && code == unowned % 256)
}

pub struct PacmanProvider<'a> {
    runner: &'a dyn CommandRunner,
    checkupdates: bool,
}

impl<'a> PacmanProvider<'a> {
    pub fn new(runner: &'a dyn CommandRunner) -> Self {
        Self::with_checkupdates(runner, super::binary_on_path(CHECKUPDATES_BIN))
    }

    pub fn with_checkupdates(runner: &'a dyn CommandRunner, checkupdates: bool) -> Self {
        Self {
            runner,
            checkupdates,
        }
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub fn updates_accurate(&self) -> bool {
        self.checkupdates
    }
}

impl PacmanProvider<'_> {
    pub fn is_available(&self) -> bool {
        super::binary_on_path(PACMAN_BIN)
    }

    pub fn scan_installed(&self, seen: &dyn Fn(usize)) -> Result<Vec<Package>, ProviderError> {
        let out = self
            .runner
            .run_counting(PACMAN_BIN, &["-Qi"], seen)
            .map_err(|source| ProviderError::Exec {
                program: PACMAN_BIN.to_string(),
                source,
            })?;
        if out.exit_code != 0 {
            return Err(ProviderError::CommandFailed {
                program: format!("{PACMAN_BIN} -Qi"),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(parse_qi(&out.stdout))
    }

    pub fn scan_updates(&self) -> Result<Vec<PendingUpdate>, ProviderError> {
        if self.checkupdates {
            return self.scan_updates_checkupdates();
        }
        tracing::warn!("pacman-contrib not installed; falling back to pacman -Qu (may be stale)");
        let out = self
            .runner
            .run(PACMAN_BIN, &["-Qu"])
            .map_err(|source| ProviderError::Exec {
                program: PACMAN_BIN.to_string(),
                source,
            })?;
        // `pacman -Qu` exits 1 without a word when there are no updates.
        // One with something on stderr is an error.
        match out.exit_code {
            0 => Ok(parse_updates(&out.stdout)),
            1 if out.stdout.trim().is_empty() && out.stderr.trim().is_empty() => Ok(Vec::new()),
            code => Err(ProviderError::CommandFailed {
                program: format!("{PACMAN_BIN} -Qu"),
                exit_code: code,
                stderr: out.stderr,
            }),
        }
    }
}

impl PacmanProvider<'_> {
    /// Exit 2 is its documented "no updates" code.
    fn scan_updates_checkupdates(&self) -> Result<Vec<PendingUpdate>, ProviderError> {
        let out = self
            .runner
            .run(CHECKUPDATES_BIN, &["--nocolor"])
            .map_err(|source| ProviderError::Exec {
                program: CHECKUPDATES_BIN.to_string(),
                source,
            })?;
        match out.exit_code {
            0 => Ok(parse_updates(&out.stdout)),
            2 => Ok(Vec::new()),
            code => Err(ProviderError::CommandFailed {
                program: format!("{CHECKUPDATES_BIN} --nocolor"),
                exit_code: code,
                stderr: out.stderr,
            }),
        }
    }
}

pub(super) fn parse_qi(stdout: &str) -> Vec<Package> {
    let mut packages = Vec::new();
    let mut record: Vec<&str> = Vec::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            if let Some(pkg) = parse_record(&record) {
                packages.push(pkg);
            }
            record.clear();
        } else {
            record.push(line);
        }
    }
    if let Some(pkg) = parse_record(&record) {
        packages.push(pkg);
    }
    packages
}

/// A line that starts with whitespace continues the previous field's value.
fn parse_record(lines: &[&str]) -> Option<Package> {
    let mut fields: HashMap<String, Vec<String>> = HashMap::new();
    let mut current: Option<String> = None;
    for &line in lines {
        if line.starts_with(|c: char| c.is_whitespace()) {
            if let Some(key) = &current {
                fields
                    .entry(key.clone())
                    .or_default()
                    .push(line.trim().to_string());
            }
        } else if let Some(idx) = line.find(':') {
            let key = line[..idx].trim().to_string();
            let value = line[idx + 1..].trim().to_string();
            fields.entry(key.clone()).or_default().push(value);
            current = Some(key);
        }
    }

    let name = fields.get("Name")?.first()?.clone();
    if name.is_empty() {
        return None;
    }
    let version = first(&fields, "Version").unwrap_or_default();
    let description = fields
        .get("Description")
        .map(|v| v.join(" "))
        .filter(|d| !d.is_empty() && d != "None");

    Some(Package {
        installation: None,
        flatpak_ref: None,
        repo_version: None,
        scope: None,
        name,
        version,
        source_id: SourceId::pacman(),
        install_reason: first(&fields, "Install Reason")
            .map(|r| parse_reason(&r))
            .unwrap_or(InstallReason::Unknown),
        size_bytes: first(&fields, "Installed Size").and_then(|s| parse_size(&s)),
        description,
        depends_on: parse_pkg_list(fields.get("Depends On")),
        required_by: parse_pkg_list(fields.get("Required By")),
        optional_deps: parse_optional_deps(fields.get("Optional Deps")),
        provides: parse_pkg_list(fields.get("Provides")),
        runtime: false,
        // Set later by the scanner, from `pacman -Qm`.
        foreign: false,
        signed: first(&fields, "Validated By").is_some_and(|v| v.contains("Signature")),
        packager: first(&fields, "Packager")
            .filter(|p| !p.is_empty() && p != "Unknown Packager" && p != "None"),
    })
}

fn first(fields: &HashMap<String, Vec<String>>, key: &str) -> Option<String> {
    fields.get(key).and_then(|v| v.first()).cloned()
}

fn parse_reason(raw: &str) -> InstallReason {
    if raw.starts_with("Explicitly") {
        InstallReason::Explicit
    } else if raw.contains("dependency") {
        InstallReason::Dependency
    } else {
        InstallReason::Unknown
    }
}

/// `glibc>=2.38`, `sh=5.2` and `libfoo.so=1-64` become the bare name.
fn strip_constraint(token: &str) -> &str {
    let end = token.find(['<', '>', '=']).unwrap_or(token.len());
    &token[..end]
}

fn parse_pkg_list(field: Option<&Vec<String>>) -> Vec<String> {
    let Some(lines) = field else {
        return Vec::new();
    };
    lines
        .iter()
        .flat_map(|line| line.split_whitespace())
        .filter(|tok| *tok != "None")
        .map(|tok| strip_constraint(tok).to_string())
        .collect()
}

/// One `name: description [installed]` per line.
fn parse_optional_deps(field: Option<&Vec<String>>) -> Vec<String> {
    let Some(lines) = field else {
        return Vec::new();
    };
    lines
        .iter()
        .filter(|line| line.as_str() != "None")
        .filter_map(|line| {
            let name = line.split(':').next()?.trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

fn parse_size(raw: &str) -> Option<u64> {
    let mut parts = raw.split_whitespace();
    let value: f64 = parts.next()?.parse().ok()?;
    let multiplier = match parts.next().unwrap_or("B") {
        "B" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024f64.powi(2),
        "GiB" => 1024f64.powi(3),
        "TiB" => 1024f64.powi(4),
        _ => return None,
    };
    Some((value * multiplier).round() as u64)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoOffer {
    pub repo: String,
    pub name: String,
    pub version: String,
}

/// `pacman -Sl`: `repo name version [installed]`, one per line.
pub fn parse_sync_list(stdout: &str) -> Vec<RepoOffer> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            Some(RepoOffer {
                repo: cols.next()?.to_string(),
                name: cols.next()?.to_string(),
                version: cols.next()?.to_string(),
            })
        })
        .collect()
}

/// The flag says whether the list is complete: a partial one cannot prove a name absent.
pub(crate) fn sync_inventory(
    runner: &dyn CommandRunner,
) -> Result<(Vec<RepoOffer>, bool), ProviderError> {
    let out = runner
        .run(PACMAN_BIN, &["-Sl"])
        .map_err(|source| ProviderError::Exec {
            program: PACMAN_BIN.to_string(),
            source,
        })?;
    // No configured repos is an empty list, not an error.
    if out.exit_code != 0 && out.stdout.trim().is_empty() {
        return Err(ProviderError::CommandFailed {
            program: format!("{PACMAN_BIN} -Sl"),
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    let offers = parse_sync_list(&out.stdout);
    let complete = out.exit_code == 0
        && out.stderr.trim().is_empty()
        && !offers.is_empty()
        && offers.len() == out.stdout.lines().count()
        && !out.stdout.contains('�');
    Ok((offers, complete))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RepoArch {
    pub accepted: Vec<String>,
    /// `(repo, arch)`, from the first package of each repo that is not `any`.
    pub served: Vec<(String, String)>,
}

pub fn parse_si_arches(stdout: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut repo: Option<String> = None;
    for line in stdout.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "Repository" => repo = Some(value.trim().to_string()),
            "Architecture" => {
                if let Some(r) = repo.take() {
                    out.push((r, value.trim().to_string()));
                }
            }
            _ => {}
        }
    }
    out
}

/// Local sync databases only. Anything unreadable gives an empty answer, never a guess.
pub fn repo_arch(runner: &dyn CommandRunner, offers: &[RepoOffer]) -> RepoArch {
    let accepted = runner
        .run("pacman-conf", &["Architecture"])
        .ok()
        .filter(|o| o.exit_code == 0)
        .map(|o| o.stdout.split_whitespace().map(String::from).collect())
        .unwrap_or_default();
    // A few names per repo: `any` packages say nothing about the arch.
    let mut per_repo: Vec<(&str, usize)> = Vec::new();
    let mut targets: Vec<String> = Vec::new();
    for o in offers {
        match per_repo.iter_mut().find(|(r, _)| *r == o.repo) {
            Some((_, n)) if *n >= 5 => continue,
            Some((_, n)) => *n += 1,
            None => per_repo.push((&o.repo, 1)),
        }
        targets.push(format!("{}/{}", o.repo, o.name));
    }
    let mut served: Vec<(String, String)> = Vec::new();
    if !targets.is_empty() {
        let args: Vec<&str> = std::iter::once("-Si")
            .chain(targets.iter().map(String::as_str))
            .collect();
        if let Ok(out) = runner.run(PACMAN_BIN, &args) {
            for (repo, arch) in parse_si_arches(&out.stdout) {
                if arch != "any" && !served.iter().any(|(r, _)| *r == repo) {
                    served.push((repo, arch));
                }
            }
        }
    }
    RepoArch { accepted, served }
}

/// `name current -> available`, from `pacman -Qu`, `checkupdates` and `<helper> -Qua`.
/// An `[ignored]` one is not pending.
pub(crate) fn parse_updates_as(stdout: &str, source: SourceId) -> Vec<PendingUpdate> {
    stdout
        .lines()
        .filter(|line| !line.contains("[ignored]"))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next()?.to_string();
            let current = parts.next()?.to_string();
            if parts.next()? != "->" {
                return None;
            }
            let available = parts.next()?.to_string();
            Some(PendingUpdate {
                package_name: name,
                current_version: current,
                available_version: available,
                source_id: source.clone(),
                size: Default::default(),
            })
        })
        .collect()
}

/// Sizes only for the exact version checkupdates reported.
/// Returns the totals when every update has one.
pub(crate) fn upgrade_sizes(
    runner: &dyn CommandRunner,
    db: &str,
    updates: &mut [PendingUpdate],
    packages: &[Package],
) -> Option<(u64, i64)> {
    let mut args = vec!["-Si", "--dbpath", db, "--"];
    args.extend(
        updates
            .iter()
            .filter(|u| u.source_id == SourceId::pacman())
            .map(|u| u.package_name.as_str()),
    );
    if args.len() == 4 {
        return None;
    }
    let out = runner.run(PACMAN_BIN, &args).ok()?;
    if out.exit_code != 0 {
        return None;
    }
    let mut sizes = HashMap::new();
    for record in out.stdout.trim().split("\n\n") {
        let fields: HashMap<_, _> = record
            .lines()
            .filter(|l| !l.starts_with(char::is_whitespace))
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim(), v.trim()))
            .collect();
        let key = (*fields.get("Name")?, *fields.get("Version")?);
        let raw = fields.get("Download Size")?;
        // pacman rounds to two decimal places. Round the high end up.
        let padding = match raw.split_whitespace().nth(1)? {
            "B" => 0,
            "KiB" => 6,
            "MiB" => 5243,
            "GiB" => 536871,
            _ => return None,
        };
        let entry = (
            parse_size(raw)?,
            padding,
            parse_size(fields.get("Installed Size")?)?,
        );
        if sizes.insert(key, entry).is_some() {
            return None;
        }
    }
    let mut total = Some((0u64, 0i64));
    for u in updates
        .iter_mut()
        .filter(|u| u.source_id == SourceId::pacman())
    {
        let Some((bytes, padding, new)) =
            sizes.remove(&(u.package_name.as_str(), u.available_version.as_str()))
        else {
            total = None;
            continue;
        };
        u.size.download = Some(bytes);
        let old = packages
            .iter()
            .find(|p| {
                p.name == u.package_name
                    && p.source_id == u.source_id
                    && p.version == u.current_version
            })
            .and_then(|p| p.size_bytes);
        let net = old.and_then(|old| {
            i64::try_from(new)
                .ok()?
                .checked_sub(i64::try_from(old).ok()?)
        });
        // From 2 GiB pacman rounds to 10 MiB, too coarse for one difference.
        u.size.net = net.filter(|_| new.max(old.unwrap_or(0)) < 2 << 30);
        total = total.zip(net).and_then(|((download, sum), net)| {
            Some((
                download.checked_add(bytes)?.checked_add(padding)?,
                sum.checked_add(net)?,
            ))
        });
    }
    total
}

fn parse_updates(stdout: &str) -> Vec<PendingUpdate> {
    parse_updates_as(stdout, SourceId::pacman())
}

#[cfg(test)]
mod tests {
    use super::{RepoOffer, parse_si_arches, parse_sync_list};

    #[test]
    fn mixed_ownership_answers_are_complete_but_missing_answers_are_not() {
        let out = include_str!("../../tests/fixtures/pacman/qo_mixed.out");
        let err = include_str!("../../tests/fixtures/pacman/qo_mixed.err");
        let unowned = err.trim().strip_prefix("error: No package owns ").unwrap();
        let paths = ["/usr/bin/sh".into(), unowned.to_owned()];
        let (known, complete) = parse_owners(&paths, out, err, 1);
        assert!(complete);
        assert_eq!(known, vec![("/usr/bin/sh".into(), "bash".into())]);
        for (stderr, code) in [
            ("", 0),
            ("", 1),
            ("error: database unavailable", 1),
            (err, 2),
        ] {
            assert_eq!(
                parse_owners(&paths, out, stderr, code),
                (known.clone(), false)
            );
        }
        assert!(
            parse_owners(
                &paths,
                "",
                &format!("{err}error: No package owns /usr/bin/sh\n"),
                2
            )
            .1
        );
    }
    #[test]
    fn owners_parse_and_unowned_paths_are_absent() {
        let out = "/usr/bin/rustc is owned by rust 1:1.99.0-1\n/usr/bin/cargo is owned by rust 1:1.99.0-1\n";
        assert_eq!(
            parse_owners(
                &["/usr/bin/rustc".into(), "/usr/bin/cargo".into()],
                out,
                "",
                0
            )
            .0,
            vec![
                ("/usr/bin/rustc".to_string(), "rust".to_string()),
                ("/usr/bin/cargo".to_string(), "rust".to_string())
            ]
        );
    }

    #[test]
    fn pending_updates_leave_out_the_ignored_ones() {
        let qu = |out: &str, code| MockRunner::new().with("pacman -Qu", out, code);
        assert_eq!(pending(&qu("", 1)).unwrap(), 0);
        let two = "a 1-1 -> 2-1\nb 1-1 -> 2-1\nc 1-1 -> 2-1 [ignored]\n";
        assert_eq!(pending(&qu(two, 0)).unwrap(), 2);
        assert!(pending(&MockRunner::new()).is_err(), "unknown is not none");
        assert!(pending(&qu("", -1)).is_err(), "killed without a word");
    }

    #[test]
    fn the_sync_list_parses_repo_name_and_version() {
        let stdout = "\
cachyos-v3 bash 5.3.15-2 [installed]
cachyos-v3 binutils 2.47-2 [installed]
core bash 5.3.15-2
core binutils 2.47-4
";
        let offers = parse_sync_list(stdout);
        assert_eq!(offers.len(), 4);
        assert_eq!(
            offers[0],
            RepoOffer {
                repo: "cachyos-v3".to_string(),
                name: "bash".to_string(),
                version: "5.3.15-2".to_string(),
            }
        );
        assert!(offers.iter().all(|o| o.version != "[installed]"));
    }

    #[test]
    fn si_records_reduce_to_repo_and_arch() {
        let out = "Repository      : core\nName            : bash\nArchitecture    : x86_64\n\nRepository      : cachyos-v3\nArchitecture    : x86_64_v3\n";
        assert_eq!(
            parse_si_arches(out),
            vec![
                ("core".to_string(), "x86_64".to_string()),
                ("cachyos-v3".to_string(), "x86_64_v3".to_string())
            ]
        );
    }

    #[test]
    fn a_line_without_three_fields_is_skipped_rather_than_guessed_at() {
        let offers = parse_sync_list("core bash\n\ngarbage\ncore zstd 1.5.7-3\n");
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].name, "zstd");
    }

    use super::*;
    use crate::providers::test_support::MockRunner;

    const QI_FIREFOX: &str = include_str!("../../tests/fixtures/pacman/qi_firefox.txt");
    const QI_DEP: &str = include_str!("../../tests/fixtures/pacman/qi_dep_package.txt");
    const QI_NONE: &str = include_str!("../../tests/fixtures/pacman/qi_none_fields.txt");
    const QI_SMALL: &str = include_str!("../../tests/fixtures/pacman/qi_small_system.txt");
    const QI_EDGE: &str = include_str!("../../tests/fixtures/pacman/qi_edge_cases.txt");
    const QU_SAMPLE: &str = include_str!("../../tests/fixtures/pacman/qu_sample.txt");
    const QU_EMPTY: &str = include_str!("../../tests/fixtures/pacman/qu_empty.txt");

    fn scan(fixture: &str) -> Vec<Package> {
        let runner = MockRunner::new().with("pacman -Qi", fixture, 0);
        PacmanProvider::new(&runner)
            .scan_installed(&|_| {})
            .unwrap()
    }

    #[test]
    fn upgrade_sizes_require_matching_versions() {
        let runner = MockRunner::new().with(
            "pacman -Si --dbpath /private -- bash",
            include_str!("../../tests/fixtures/pacman/si_bash.txt"),
            0,
        );
        let pkgs = scan(include_str!(
            "../../tests/fixtures/pacman/qi_dep_package.txt"
        ));
        let mut updates = super::parse_updates("bash 5.3.9-2 -> 5.3.20-1");
        let (download, net) =
            super::upgrade_sizes(&runner, "/private", &mut updates, &pkgs).unwrap();
        assert_eq!(download, super::parse_size("1954.93 KiB").unwrap() + 6);
        assert_eq!(
            net,
            super::parse_size("9820.16 KiB").unwrap() as i64 - pkgs[0].size_bytes.unwrap() as i64
        );
        assert_eq!(updates[0].size.download, super::parse_size("1954.93 KiB"));
        assert_eq!(updates[0].size.net, Some(net));
        // One update without a match costs the total, not the sizes known.
        updates.extend(super::parse_updates("zlib 1-1 -> 2-1"));
        updates.swap(0, 1);
        let both = MockRunner::new().with(
            "pacman -Si --dbpath /private -- zlib bash",
            include_str!("../../tests/fixtures/pacman/si_bash.txt"),
            0,
        );
        updates[1].size = Default::default();
        assert!(super::upgrade_sizes(&both, "/private", &mut updates, &pkgs).is_none());
        assert_eq!(updates[0].size, Default::default());
        assert_eq!(updates[1].size.net, Some(net));
        updates.remove(0);
        updates[0].size = Default::default();
        updates[0].available_version.push('x');
        assert!(super::upgrade_sizes(&runner, "/private", &mut updates, &pkgs).is_none());
        assert_eq!(updates[0].size, Default::default());
    }

    fn find<'a>(pkgs: &'a [Package], name: &str) -> &'a Package {
        pkgs.iter()
            .find(|p| p.name == name)
            .expect("package present")
    }

    #[test]
    fn firefox_is_explicit_with_multiline_optional_deps() {
        let pkgs = scan(QI_FIREFOX);
        assert_eq!(pkgs.len(), 1);
        let firefox = &pkgs[0];
        assert_eq!(firefox.name, "firefox");
        assert_eq!(firefox.install_reason, InstallReason::Explicit);
        assert!(firefox.provides.is_empty(), "Provides was None");
        assert!(firefox.required_by.is_empty(), "Required By was None");
        assert_eq!(firefox.optional_deps.len(), 6);
        assert_eq!(firefox.optional_deps[0], "hunspell-en_US");
        assert!(firefox.depends_on.contains(&"glibc".to_string()));
    }

    #[test]
    fn bash_is_dependency_with_provides_and_stripped_constraints() {
        let bash = scan(QI_DEP).into_iter().find(|p| p.name == "bash").unwrap();
        assert_eq!(bash.install_reason, InstallReason::Dependency);
        assert_eq!(bash.provides, vec!["sh".to_string()]);
        assert!(bash.depends_on.contains(&"readline".to_string()));
        assert!(bash.depends_on.contains(&"libreadline.so".to_string()));
        assert_eq!(bash.optional_deps, vec!["bash-completion".to_string()]);
        assert!(!bash.required_by.is_empty());
    }

    #[test]
    fn none_fields_become_empty_vecs() {
        let pkgs = scan(QI_NONE);
        let leaf = find(&pkgs, "adwaita-cursors");
        assert!(leaf.depends_on.is_empty());
        assert!(leaf.provides.is_empty());
        assert!(leaf.optional_deps.is_empty());
        assert_eq!(leaf.required_by, vec!["adwaita-icon-theme".to_string()]);
    }

    #[test]
    fn small_system_parses_every_record() {
        let pkgs = scan(QI_SMALL);
        assert_eq!(pkgs.len(), 3);
    }

    #[test]
    fn edge_cases_cover_constraints_multiline_desc_and_sizes() {
        let pkgs = scan(QI_EDGE);
        assert_eq!(pkgs.len(), 2);

        let libfoo = find(&pkgs, "libfoo");
        assert_eq!(
            libfoo.provides,
            vec!["libfoo.so".to_string(), "foo-compat".to_string()]
        );
        assert_eq!(
            libfoo.depends_on,
            vec!["glibc".to_string(), "gcc-libs".to_string()]
        );
        assert!(
            libfoo
                .description
                .as_deref()
                .unwrap()
                .contains("second line"),
            "multiline description should be joined"
        );
        assert_eq!(libfoo.size_bytes, Some(956 * 1024));

        let bigpkg = find(&pkgs, "bigpkg");
        assert_eq!(bigpkg.install_reason, InstallReason::Explicit);
        assert_eq!(
            bigpkg.optional_deps,
            vec!["optdep-one".to_string(), "optdep-two".to_string()]
        );
        assert_eq!(
            bigpkg.size_bytes,
            Some((1.23 * 1024f64.powi(3)).round() as u64)
        );
    }

    #[test]
    fn scan_installed_nonzero_exit_is_error() {
        let runner = MockRunner::new().with("pacman -Qi", "", 1);
        assert!(
            PacmanProvider::new(&runner)
                .scan_installed(&|_| {})
                .is_err()
        );
    }

    fn qu_provider(runner: &MockRunner) -> PacmanProvider<'_> {
        PacmanProvider::with_checkupdates(runner, false)
    }

    #[test]
    fn parse_updates_fixture_has_expected_count() {
        let runner = MockRunner::new().with("pacman -Qu", QU_SAMPLE, 0);
        let ups = qu_provider(&runner).scan_updates().unwrap();
        assert_eq!(ups.len(), 4);
        assert_eq!(ups[0].package_name, "firefox");
        assert_eq!(ups[0].current_version, "128.0-1");
        assert_eq!(ups[0].available_version, "129.0-1");
    }

    #[test]
    fn empty_update_fixture_yields_none() {
        let runner = MockRunner::new().with("pacman -Qu", QU_EMPTY, 0);
        assert_eq!(qu_provider(&runner).scan_updates().unwrap().len(), 0);
    }

    #[test]
    fn no_updates_exit_one_is_empty_not_error() {
        let runner = MockRunner::new().with("pacman -Qu", "", 1);
        assert_eq!(qu_provider(&runner).scan_updates().unwrap().len(), 0);
    }

    #[test]
    fn exit_one_with_a_reason_is_an_error() {
        let runner = MockRunner::new().fails("pacman -Qu", "error: database is locked", 1);
        assert!(qu_provider(&runner).scan_updates().is_err());
    }

    #[test]
    fn parse_updates_ignores_malformed_line() {
        let runner = MockRunner::new().with("pacman -Qu", "garbage line without arrow\n", 0);
        assert_eq!(qu_provider(&runner).scan_updates().unwrap().len(), 0);
    }

    const CHECKUPDATES_FIXTURE: &str =
        include_str!("../../tests/fixtures/pacman/checkupdates_sample.txt");

    #[test]
    fn checkupdates_is_preferred_and_parses_the_same_format() {
        let runner = MockRunner::new().with("checkupdates --nocolor", CHECKUPDATES_FIXTURE, 0);
        let provider = PacmanProvider::with_checkupdates(&runner, true);
        assert!(provider.updates_accurate());
        let ups = provider.scan_updates().unwrap();
        assert_eq!(ups.len(), 6);
        assert_eq!(ups[0].package_name, "accountsservice");
        assert_eq!(ups[0].current_version, "26.26.9-1.1");
        assert_eq!(ups[0].available_version, "26.27.3-1.1");
    }

    #[test]
    fn checkupdates_exit_two_means_no_updates() {
        let runner = MockRunner::new().with("checkupdates --nocolor", "", 2);
        let provider = PacmanProvider::with_checkupdates(&runner, true);
        assert_eq!(provider.scan_updates().unwrap().len(), 0);
    }

    #[test]
    fn checkupdates_other_failures_are_errors() {
        let runner = MockRunner::new().with("checkupdates --nocolor", "", 1);
        let provider = PacmanProvider::with_checkupdates(&runner, true);
        assert!(provider.scan_updates().is_err());
    }

    #[test]
    fn fallback_provider_reports_inaccurate_updates() {
        let runner = MockRunner::new();
        assert!(!qu_provider(&runner).updates_accurate());
    }

    #[test]
    fn strip_constraint_handles_every_operator() {
        assert_eq!(strip_constraint("glibc"), "glibc");
        assert_eq!(strip_constraint("glibc>=2.38"), "glibc");
        assert_eq!(strip_constraint("sh=5.2"), "sh");
        assert_eq!(strip_constraint("libfoo.so=1-64"), "libfoo.so");
        assert_eq!(strip_constraint("python<4"), "python");
    }

    #[test]
    fn parse_reason_maps_known_strings() {
        assert_eq!(
            parse_reason("Explicitly installed"),
            InstallReason::Explicit
        );
        assert_eq!(
            parse_reason("Installed as a dependency for another package"),
            InstallReason::Dependency
        );
        assert_eq!(parse_reason("something else"), InstallReason::Unknown);
    }

    #[test]
    fn parse_size_handles_each_unit() {
        assert_eq!(parse_size("512.00 B"), Some(512));
        assert_eq!(parse_size("956.00 KiB"), Some(956 * 1024));
        assert_eq!(parse_size("12.00 MiB"), Some(12 * 1024 * 1024));
        assert_eq!(parse_size("1.00 GiB"), Some(1024u64.pow(3)));
    }

    #[test]
    fn parse_size_rejects_garbage() {
        assert_eq!(parse_size("not-a-number MiB"), None);
        assert_eq!(parse_size("12.0 Petabytes"), None);
        assert_eq!(parse_size(""), None);
    }

    #[test]
    fn parse_pkg_list_drops_none_and_strips_constraints() {
        let field = vec!["readline  libreadline.so=8-64  glibc".to_string()];
        assert_eq!(
            parse_pkg_list(Some(&field)),
            vec!["readline", "libreadline.so", "glibc"]
        );
        assert_eq!(
            parse_pkg_list(Some(&vec!["None".to_string()])),
            Vec::<String>::new()
        );
        assert_eq!(parse_pkg_list(None), Vec::<String>::new());
    }

    #[test]
    fn parse_optional_deps_keeps_only_names() {
        let field = vec![
            "hunspell-en_US: Spell checking, American English".to_string(),
            "libnotify: Notification integration [installed]".to_string(),
        ];
        assert_eq!(
            parse_optional_deps(Some(&field)),
            vec!["hunspell-en_US", "libnotify"]
        );
        assert_eq!(
            parse_optional_deps(Some(&vec!["None".to_string()])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn update_command_is_full_system_upgrade_without_noconfirm() {
        assert_eq!(update_command(), vec!["pacman", "-Syu"]);
        assert!(!update_command().iter().any(|a| a == "--noconfirm"));
    }
}
