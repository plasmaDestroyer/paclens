//! Columns are always named: flatpak's default order changes between versions.

use crate::model::{
    FlatpakScope, InstallReason, Package, PendingUpdate, RuntimeRef, SourceId, UpdateSize,
};

use super::{CommandRunner, ProviderError};

pub const FLATPAK_BIN: &str = "flatpak";

const LIST_COLUMNS: &str =
    "--columns=application,name,version,origin,installation,runtime,size,ref";
const UPDATE_COLUMNS: &str = "--columns=application,version,download-size,installed-size";

/// `--noninteractive` drops flatpak's own questions; paclens confirms first.
pub fn update_command(installation: &str) -> Vec<String> {
    vec![
        FLATPAK_BIN.to_string(),
        "update".to_string(),
        flag(installation),
        "--noninteractive".to_string(),
    ]
}

/// Keeps a runtime that updates and cleanups would remove.
pub fn pin_command(runtime: &RuntimeRef) -> Vec<String> {
    vec![
        FLATPAK_BIN.to_string(),
        "pin".to_string(),
        flag(&runtime.installation),
        format!("{}/{}/{}", runtime.name, runtime.arch, runtime.branch),
    ]
}

/// Long enough to type a password: in the system's installation the desktop can ask for one.
pub fn keep(runtime: &RuntimeRef) -> bool {
    let command = pin_command(runtime);
    let args: Vec<&str> = command[1..].iter().map(String::as_str).collect();
    let runner = super::SystemCommandRunner::new(120);
    runner
        .run(&command[0], &args)
        .is_ok_and(|o| o.exit_code == 0)
}

fn flag(installation: &str) -> String {
    match installation {
        "user" => FlatpakScope::User.flag().to_owned(),
        "system" => FlatpakScope::System.flag().to_owned(),
        name => format!("--installation={name}"),
    }
}

pub struct FlatpakProvider<'a> {
    runner: &'a dyn CommandRunner,
}

impl<'a> FlatpakProvider<'a> {
    pub fn new(runner: &'a dyn CommandRunner) -> Self {
        Self { runner }
    }
}

impl FlatpakProvider<'_> {
    pub fn is_available(&self) -> bool {
        super::binary_on_path(FLATPAK_BIN)
    }

    /// Runtimes too, because `flatpak update` updates both. Branches and arches
    /// share an ID, so keep one row per ref, kind and installation.
    pub fn scan_installed(&self) -> Result<Vec<Package>, ProviderError> {
        let apps = self.list(&["list", "--app", LIST_COLUMNS], false)?;
        let mut runtimes = self.list(&["list", "--runtime", LIST_COLUMNS], true)?;

        let mut packages = apps;
        packages.append(&mut runtimes);
        fn identity(p: &Package) -> (&str, bool, Option<&str>, &str) {
            (
                &p.name,
                p.runtime,
                p.installation.as_deref(),
                p.flatpak_ref.as_deref().unwrap_or(&p.version),
            )
        }
        packages.sort_by(|a, b| identity(a).cmp(&identity(b)));
        packages.dedup_by(|a, b| identity(a) == identity(b));
        Ok(packages)
    }

    /// No `--app` filter: runtime updates count too.
    pub fn scan_updates(&self) -> Result<Vec<PendingUpdate>, ProviderError> {
        let out = self
            .runner
            .run(FLATPAK_BIN, &["remote-ls", "--updates", UPDATE_COLUMNS])
            .map_err(|source| ProviderError::Exec {
                program: FLATPAK_BIN.to_string(),
                source,
            })?;
        if out.exit_code != 0 {
            return Err(ProviderError::CommandFailed {
                program: format!("{FLATPAK_BIN} remote-ls --updates"),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        let mut updates = parse_updates(&out.stdout);
        // The update command and plan address IDs, not individual refs.
        updates.sort_by(|a, b| a.package_name.cmp(&b.package_name));
        updates.dedup_by(|a, b| {
            if a.package_name != b.package_name {
                return false;
            }
            if a.available_version != b.available_version {
                b.available_version.clear();
            }
            if a.size != b.size {
                b.size = UpdateSize::default();
            }
            true
        });
        Ok(updates)
    }
}

impl FlatpakProvider<'_> {
    /// Without a terminal flatpak lists what it would do, answers its own question with `n` and
    /// fails. Never with `--noninteractive`: that would run it.
    pub fn update_removes(&self, installation: &str) -> Option<Vec<RuntimeRef>> {
        let flag = flag(installation);
        let out = self.runner.run(FLATPAK_BIN, &["update", &flag]).ok()?;
        // A renamed app: here the question got a no, and the update itself says yes.
        if out.stdout.contains("in favor of") || out.stdout.contains("Replace?") {
            return None;
        }
        // Not any `[Y/n]`: it can ask about a missing runtime before it has a list.
        let looked = ["Nothing to update", "Proceed with these changes"]
            .iter()
            .any(|end| out.stdout.contains(end));
        looked.then(|| parse_removals(&out.stdout, installation))
    }

    /// Unanswered too, so nothing is removed.
    pub fn unused(&self, installation: &str) -> Vec<RuntimeRef> {
        let flag = flag(installation);
        let args = ["uninstall", &flag, "--unused"];
        let out = self.runner.run(FLATPAK_BIN, &args);
        out.map(|o| parse_removals(&o.stdout, installation))
            .unwrap_or_default()
    }

    fn list(&self, args: &[&str], runtime: bool) -> Result<Vec<Package>, ProviderError> {
        let out = self
            .runner
            .run(FLATPAK_BIN, args)
            .map_err(|source| ProviderError::Exec {
                program: FLATPAK_BIN.to_string(),
                source,
            })?;
        if out.exit_code != 0 {
            return Err(ProviderError::CommandFailed {
                program: format!("{FLATPAK_BIN} {}", args.join(" ")),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(parse_list(&out.stdout, runtime))
    }
}

/// Rows read ` 1.`, state, id, branch, operation: `r` is a removal. With a ref of another
/// architecture among them, each has its architecture before the branch.
fn parse_removals(stdout: &str, installation: &str) -> Vec<RuntimeRef> {
    let removal = |line: &str| {
        let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
        let (name, arch, branch) = match cols[..] {
            [_, _, name, branch, "r", ..] => (name, "", branch),
            [_, _, name, arch, branch, "r", ..] => (name, arch, branch),
            _ => return None,
        };
        Some(RuntimeRef {
            installation: installation.to_string(),
            name: name.to_string(),
            arch: arch.to_string(),
            branch: branch.to_string(),
        })
    };
    stdout.lines().filter_map(removal).collect()
}

fn parse_scope(installation: &str) -> FlatpakScope {
    match installation.trim() {
        "user" => FlatpakScope::User,
        _ => FlatpakScope::System,
    }
}

fn parse_list(stdout: &str, runtime: bool) -> Vec<Package> {
    stdout
        .lines()
        .filter_map(|line| {
            if line.trim().is_empty() {
                return None;
            }
            let mut cols = line.split('\t');
            let app_id = cols.next()?.trim();
            if app_id.is_empty() {
                return None;
            }
            let display_name = cols.next().unwrap_or_default().trim();
            let version = cols.next().unwrap_or_default().trim();
            let _origin = cols.next().unwrap_or_default().trim();
            let installation = cols.next().unwrap_or_default();
            // The runtime column reads "org.gnome.Platform/x86_64/50"; runtime rows leave it empty.
            let runtime_dep = cols
                .next()
                .unwrap_or_default()
                .trim()
                .split('/')
                .next()
                .filter(|r| !r.is_empty())
                .map(|r| r.to_string());
            let size_bytes = parse_flatpak_size(cols.next().unwrap_or_default().trim());
            Some(Package {
                installation: (!installation.trim().is_empty())
                    .then(|| installation.trim().to_owned()),
                flatpak_ref: cols
                    .next()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .map(str::to_owned),
                repo_version: None,
                name: app_id.to_string(),
                version: version.to_string(),
                source_id: SourceId::flatpak(),
                install_reason: InstallReason::Unknown,
                size_bytes,
                description: (!display_name.is_empty()).then(|| display_name.to_string()),
                depends_on: runtime_dep.into_iter().collect(),
                required_by: Vec::new(),
                optional_deps: Vec::new(),
                provides: Vec::new(),
                runtime,
                scope: Some(parse_scope(installation)),
                foreign: false,
                signed: false,
                packager: None,
            })
        })
        .collect()
}

/// Flatpak's sizes are decimal: 1 kB is 1000 bytes.
fn parse_flatpak_size(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let number: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("bytes");
    let factor: f64 = match unit {
        "bytes" | "byte" | "B" => 1.0,
        "kB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((number * factor) as u64)
}

/// This command gives no current version, old size or scope: `net` holds
/// the full new size until the scanner compares it with the installed list.
fn parse_updates(stdout: &str) -> Vec<PendingUpdate> {
    stdout
        .lines()
        .filter_map(|line| {
            if line.trim().is_empty() {
                return None;
            }
            let mut cols = line.split('\t');
            let app_id = cols.next()?.trim();
            if app_id.is_empty() {
                return None;
            }
            let available = cols.next().unwrap_or_default().trim();
            let mut size = || parse_flatpak_size(cols.next()?);
            let download = size();
            let installed = size().and_then(|b| i64::try_from(b).ok());
            Some(PendingUpdate {
                package_name: app_id.to_string(),
                current_version: String::new(),
                available_version: available.to_string(),
                source_id: SourceId::flatpak(),
                size: UpdateSize {
                    download,
                    net: installed,
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    const LIST_KEY: &str = "flatpak list --app --columns=application,name,version,origin,installation,runtime,size,ref";
    const RUNTIME_KEY: &str = "flatpak list --runtime --columns=application,name,version,origin,installation,runtime,size,ref";
    const UPDATES_KEY: &str =
        "flatpak remote-ls --updates --columns=application,version,download-size,installed-size";

    const LIST_FIXTURE: &str = include_str!("../../tests/fixtures/flatpak/list_apps.txt");
    const RUNTIME_FIXTURE: &str = include_str!("../../tests/fixtures/flatpak/list_runtimes.txt");
    const UPDATES_FIXTURE: &str =
        include_str!("../../tests/fixtures/flatpak/remote_ls_updates.txt");

    fn runner_with_lists(apps: &str, runtimes: &str) -> MockRunner {
        MockRunner::new()
            .with(LIST_KEY, apps, 0)
            .with(RUNTIME_KEY, runtimes, 0)
    }

    #[test]
    fn parse_flatpak_size_reads_decimal_units() {
        assert_eq!(parse_flatpak_size("12.7 MB"), Some(12_700_000));
        assert_eq!(parse_flatpak_size("1.2 GB"), Some(1_200_000_000));
        assert_eq!(parse_flatpak_size("45 kB"), Some(45_000));
        assert_eq!(parse_flatpak_size("512 bytes"), Some(512));
        assert_eq!(parse_flatpak_size(""), None);
        assert_eq!(parse_flatpak_size("weird"), None);
    }

    #[test]
    fn installed_lists_carry_sizes() {
        let runner = runner_with_lists(LIST_FIXTURE, RUNTIME_FIXTURE);
        let provider = FlatpakProvider::new(&runner);
        let pkgs = provider.scan_installed().unwrap();
        let firefox = pkgs
            .iter()
            .find(|p| p.name == "org.mozilla.firefox")
            .unwrap();
        assert_eq!(firefox.size_bytes, Some(241_700_000));
        let gl = pkgs
            .iter()
            .find(|p| p.name == "org.freedesktop.Platform.GL.default")
            .unwrap();
        assert!(gl.runtime);
        assert_eq!(gl.size_bytes, Some(658_500_000));
    }

    #[test]
    fn parse_list_apps_fixture_has_expected_count() {
        let runner = runner_with_lists(LIST_FIXTURE, "");
        let provider = FlatpakProvider::new(&runner);
        let pkgs = provider.scan_installed().unwrap();
        assert_eq!(pkgs.len(), 3);
        assert!(pkgs.iter().all(|p| !p.runtime));
        assert!(pkgs.iter().any(|p| p.name == "org.mozilla.firefox"));
    }

    #[test]
    fn same_app_in_both_installations_is_two_packages() {
        let firefox = LIST_FIXTURE.lines().next().unwrap();
        let apps = format!(
            "{LIST_FIXTURE}{}\n",
            firefox.replace("\tsystem\t", "\tuser\t")
        );
        let runner = runner_with_lists(&apps, "");
        let packages = FlatpakProvider::new(&runner).scan_installed().unwrap();
        let copies: Vec<_> = packages
            .iter()
            .filter(|p| p.name == "org.mozilla.firefox")
            .collect();
        assert_eq!(copies.len(), 2);
        assert!(copies.iter().any(|p| p.scope == Some(FlatpakScope::User)));
        assert!(copies.iter().any(|p| p.scope == Some(FlatpakScope::System)));
    }

    #[test]
    fn legacy_rows_without_refs_keep_version_fallback() {
        let runner = runner_with_lists("", RUNTIME_FIXTURE);
        let provider = FlatpakProvider::new(&runner);
        let pkgs = provider.scan_installed().unwrap();
        assert!(pkgs.len() < 9, "dupes not collapsed: {}", pkgs.len());
        assert!(pkgs.iter().all(|p| p.runtime));
        assert!(
            pkgs.iter().any(|p| p.name == "org.gnome.Platform"),
            "missing gnome platform"
        );
        let gl: Vec<_> = pkgs
            .iter()
            .filter(|p| p.name == "org.freedesktop.Platform.GL.default")
            .collect();
        assert_eq!(gl.len(), 1, "GL.default should dedup to one");
    }

    #[test]
    fn apps_and_runtimes_merge_into_one_list() {
        let runner = runner_with_lists(LIST_FIXTURE, RUNTIME_FIXTURE);
        let provider = FlatpakProvider::new(&runner);
        let pkgs = provider.scan_installed().unwrap();
        assert!(pkgs.iter().any(|p| !p.runtime));
        assert!(pkgs.iter().any(|p| p.runtime));
    }

    #[test]
    fn parse_updates_fixture_has_expected_count() {
        let runner = MockRunner::new().with(UPDATES_KEY, UPDATES_FIXTURE, 0);
        let provider = FlatpakProvider::new(&runner);
        assert_eq!(provider.scan_updates().unwrap().len(), 2);
    }

    #[test]
    fn parse_list_apps_reads_columns_and_scope() {
        let stdout = "org.mozilla.firefox\tFirefox\t128.0\tflathub\tsystem\n\
                      md.obsidian.Obsidian\tObsidian\t1.6.0\tflathub\tuser\n";
        let runner = runner_with_lists(stdout, "");
        let provider = FlatpakProvider::new(&runner);
        let pkgs = provider.scan_installed().unwrap();
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].name, "md.obsidian.Obsidian");
        assert_eq!(pkgs[0].source_id, SourceId::flatpak());
        assert_eq!(pkgs[0].scope, Some(FlatpakScope::User));
        assert_eq!(pkgs[1].name, "org.mozilla.firefox");
        assert_eq!(pkgs[1].version, "128.0");
        assert_eq!(pkgs[1].description.as_deref(), Some("Firefox"));
        assert_eq!(pkgs[1].source_id, SourceId::flatpak());
        assert_eq!(pkgs[1].scope, Some(FlatpakScope::System));
    }

    #[test]
    fn parse_list_apps_handles_missing_version() {
        let stdout = "org.example.App\tExample\t\tflathub\tuser\n";
        let runner = runner_with_lists(stdout, "");
        let provider = FlatpakProvider::new(&runner);
        let pkgs = provider.scan_installed().unwrap();
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].version, "");
    }

    #[test]
    fn empty_list_is_ok_not_error() {
        let runner = runner_with_lists("", "");
        let provider = FlatpakProvider::new(&runner);
        assert_eq!(provider.scan_installed().unwrap().len(), 0);
    }

    #[test]
    fn parse_updates_reads_app_and_version() {
        let stdout = "org.mozilla.firefox\t129.0\n";
        let runner = MockRunner::new().with(UPDATES_KEY, stdout, 0);
        let provider = FlatpakProvider::new(&runner);
        let ups = provider.scan_updates().unwrap();
        assert_eq!(ups.len(), 1);
        assert_eq!(ups[0].package_name, "org.mozilla.firefox");
        assert_eq!(ups[0].available_version, "129.0");
        assert_eq!(ups[0].source_id, SourceId::flatpak());
    }

    #[test]
    fn updates_carry_sizes_unless_two_remotes_disagree() {
        // flatpak puts a no-break space before the unit.
        let stdout = "a.b.C\t2\t239.1\u{a0}MB\t12.9\u{a0}MB\n\
                      a.b.D\t2\t1.0\u{a0}MB\t2.0\u{a0}MB\na.b.D\t2\t3.0\u{a0}MB\t2.0\u{a0}MB\n";
        let runner = MockRunner::new().with(UPDATES_KEY, stdout, 0);
        let ups = FlatpakProvider::new(&runner).scan_updates().unwrap();
        assert_eq!(ups[0].size.download, Some(239_100_000));
        // The scanner turns this into a difference.
        assert_eq!(ups[0].size.net, Some(12_900_000));
        assert_eq!(ups[1].size, UpdateSize::default());
    }

    #[test]
    fn parse_scope_maps_installation_column() {
        assert_eq!(parse_scope("user"), FlatpakScope::User);
        assert_eq!(parse_scope("system"), FlatpakScope::System);
        // Anything unexpected counts as system, the careful choice.
        assert_eq!(parse_scope("default"), FlatpakScope::System);
        assert_eq!(parse_scope(" user "), FlatpakScope::User);
    }

    #[test]
    fn update_command_is_scoped_and_noninteractive() {
        assert_eq!(
            update_command("user"),
            vec!["flatpak", "update", "--user", "--noninteractive"]
        );
        assert_eq!(
            update_command("system"),
            vec!["flatpak", "update", "--system", "--noninteractive"]
        );
    }
    #[test]
    fn named_system_installations_keep_each_ref() {
        let refs = include_str!("../../tests/fixtures/flatpak/gl_refs.txt");
        let data = refs.replace("user", "work") + &refs.replace("user", "test");
        let runner = runner_with_lists("", &data);
        let pkgs = FlatpakProvider::new(&runner).scan_installed().unwrap();
        assert_eq!(pkgs.len(), 8);
        assert_eq!(pkgs[0].installation.as_deref(), Some("test"));
    }
    #[test]
    fn same_version_keeps_four_distinct_gl_refs() {
        let refs = include_str!("../../tests/fixtures/flatpak/gl_refs.txt");
        let runner = runner_with_lists("", &refs.repeat(2));
        let pkgs = FlatpakProvider::new(&runner).scan_installed().unwrap();
        assert_eq!(pkgs.len(), 4);
        assert_eq!(pkgs[0].size_bytes, Some(462_000_000));
        assert!(
            pkgs[3]
                .flatpak_ref
                .as_deref()
                .unwrap()
                .ends_with("/26.08-extra")
        );
    }
    #[test]
    fn repeated_update_ids_count_once() {
        let runner = MockRunner::new().with(UPDATES_KEY, &UPDATES_FIXTURE.repeat(2), 0);
        assert_eq!(
            FlatpakProvider::new(&runner).scan_updates().unwrap().len(),
            2
        );
    }

    fn gone(installation: &str) -> Vec<RuntimeRef> {
        ["Breeze-Dark", "Catppuccin-Latte-Grey"]
            .map(|theme| RuntimeRef {
                installation: installation.into(),
                name: format!("org.gtk.Gtk3theme.{theme}"),
                arch: String::new(),
                branch: "3.22".into(),
            })
            .into()
    }

    #[test]
    fn an_unanswered_update_names_what_it_would_remove() {
        let text = include_str!("../../tests/fixtures/flatpak/update_removes.txt");
        let kept = "Looking for updates…\n\n 1.\t   \torg.a\t3.22\tu\tflathub\t< 131.4 kB\n\nProceed with these changes to the system installation? [Y/n]: n\n";
        let runner = MockRunner::new()
            .with("flatpak update --user", text, 1)
            .with("flatpak update --system", kept, 1)
            .with(
                "flatpak update --installation=a",
                "Looking for updates…\n",
                1,
            )
            .with("flatpak update --installation=b", "Nothing to update.\n", 0)
            .with(
                "flatpak update --installation=c",
                "Required runtime for org.a/x86_64/stable found in remote flathub\nDo you want to install it? [Y/n]: n\n",
                1,
            );
        let provider = FlatpakProvider::new(&runner);
        assert_eq!(provider.update_removes("user"), Some(gone("user")));
        assert_eq!(provider.update_removes("system"), Some(Vec::new()));
        assert_eq!(provider.update_removes("a"), None, "it never got to a list");
        assert_eq!(provider.update_removes("b"), Some(Vec::new()));
        assert_eq!(provider.update_removes("c"), None, "asked too early");
    }

    #[test]
    fn another_architecture_moves_the_columns() {
        let text =
            " 1.\t   \torg.a\ti386\t47\tr\n 2.\t   \torg.b\tx86_64\t48\tu\tflathub\t< 1 kB\n";
        let found = parse_removals(text, "user");
        assert_eq!(found.len(), 1);
        assert_eq!(pin_command(&found[0]).last().unwrap(), "org.a/i386/47");
    }

    #[test]
    fn a_renamed_app_leaves_the_list_open() {
        let text = "Info: app org.a branch stable is end-of-life, in favor of org.b branch stable\nNothing to update.\n";
        let runner = MockRunner::new().with("flatpak update --user", text, 0);
        assert_eq!(FlatpakProvider::new(&runner).update_removes("user"), None);
    }

    #[test]
    fn unused_is_flatpaks_own_list() {
        let text = include_str!("../../tests/fixtures/flatpak/uninstall_unused.txt");
        let runner = MockRunner::new().with("flatpak uninstall --system --unused", text, 1);
        let provider = FlatpakProvider::new(&runner);
        assert_eq!(provider.unused("system"), gone("system"));
        assert!(provider.unused("user").is_empty());
    }

    #[test]
    fn a_runtime_is_pinned_where_it_is_installed() {
        let command = pin_command(&gone("user")[0]).join(" ");
        assert_eq!(
            command,
            "flatpak pin --user org.gtk.Gtk3theme.Breeze-Dark//3.22"
        );
    }

    #[test]
    fn an_unused_runtime_is_of_one_architecture() {
        let runner = runner_with_lists(
            "",
            "org.a\tA\t\tflathub\tuser\t\t1 MB\torg.a/i386/47\norg.a\tA\t\tflathub\tuser\t\t1 MB\torg.a/x/47\n",
        );
        let text = std::env::consts::ARCH;
        let mut packages = FlatpakProvider::new(&runner).scan_installed().unwrap();
        packages[1].flatpak_ref = Some(format!("org.a/{text}/47"));
        let mut one = RuntimeRef {
            installation: "user".into(),
            name: "org.a".into(),
            arch: String::new(),
            branch: "47".into(),
        };
        let is = |one: &RuntimeRef| packages.iter().map(|p| one.is(p)).collect::<Vec<_>>();
        assert_eq!(is(&one), [false, true]);
        one.arch = "i386".into();
        assert_eq!(is(&one), [true, false]);
    }

    #[test]
    fn an_unused_runtime_is_one_branch_in_one_installation() {
        let runner = runner_with_lists(
            "",
            "org.a\tA\t\tflathub\tuser\t\t1 MB\torg.a/x86_64/47\norg.a\tA\t\tflathub\tuser\t\t1 MB\torg.a/x86_64/48\n",
        );
        let mut scan = crate::model::ScanResult::empty();
        scan.packages = FlatpakProvider::new(&runner).scan_installed().unwrap();
        scan.flatpak_unused = vec![RuntimeRef {
            installation: "user".into(),
            name: "org.a".into(),
            arch: String::new(),
            branch: "47".into(),
        }];
        let unused = scan.unused_runtimes();
        assert_eq!(unused.len(), 1);
        assert_eq!(unused[0].flatpak_ref.as_deref(), Some("org.a/x86_64/47"));
    }
}
