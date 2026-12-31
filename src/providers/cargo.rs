//! Read from `.crates.toml`, not `~/.cargo/bin`: most of what is there belongs to rustup.

use serde::Deserialize;

use crate::model::{InstallReason, Package, PendingUpdate, SourceId};
use crate::providers::{CommandRunner, ProviderError};

pub const CARGO_BIN: &str = "cargo";
/// `cargo-update`'s binary. Optional: without it there is no update detection.
pub const INSTALL_UPDATE_BIN: &str = "cargo-install-update";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Registry,
    /// `--path` or git: no published version to compare with.
    Local,
}

#[derive(Deserialize)]
struct CratesToml {
    #[serde(default)]
    v1: std::collections::HashMap<String, Vec<String>>,
}

/// Splits `"ripgrep 14.1.1 (registry+https://...)"`. Cargo does not promise
/// this format, so a key that does not parse is skipped.
fn parse_key(key: &str) -> Option<(String, String, Origin)> {
    let (name, rest) = key.split_once(' ')?;
    let (version, source) = rest.split_once(' ')?;
    let source = source.strip_prefix('(')?.strip_suffix(')')?;
    let origin = if source.starts_with("registry+") {
        Origin::Registry
    } else {
        Origin::Local
    };
    (!name.is_empty() && !version.is_empty())
        .then(|| (name.to_string(), version.to_string(), origin))
}

pub fn parse_installed(text: &str) -> Result<Vec<Package>, ProviderError> {
    let parsed: CratesToml = toml::from_str(text).map_err(|err| ProviderError::CommandFailed {
        program: "cargo".to_string(),
        exit_code: 0,
        stderr: format!("could not read ~/.cargo/.crates.toml: {err}"),
    })?;

    let mut out: Vec<Package> = parsed
        .v1
        .iter()
        .filter_map(|(key, bins)| {
            let (name, version, origin) = parse_key(key)?;
            Some(Package {
                installation: None,
                flatpak_ref: None,
                repo_version: None,
                name,
                version,
                source_id: SourceId::cargo(),
                install_reason: InstallReason::Explicit,
                size_bytes: None,
                description: None,
                depends_on: Vec::new(),
                required_by: Vec::new(),
                optional_deps: Vec::new(),
                provides: bins.clone(),
                runtime: false,
                scope: None,
                // A path or git install, which has no upstream version to compare against.
                foreign: origin == Origin::Local,
                signed: false,
                packager: None,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// ```text
/// Package  Installed  Latest   Needs update
/// ripgrep  14.1.1     14.1.2   Yes
/// eza      0.20.1     0.20.1   No
/// ```
/// A crate cargo cannot place shows `No` and a dash for the latest version.
pub fn parse_updates(stdout: &str) -> Vec<PendingUpdate> {
    stdout
        .lines()
        .skip_while(|line| !line.starts_with("Package"))
        .skip(1)
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let name = cols.next()?;
            let current = cols.next()?;
            let latest = cols.next()?;
            let needs = cols.next()?;
            (needs.eq_ignore_ascii_case("yes") && latest != "-").then(|| PendingUpdate {
                package_name: name.to_string(),
                current_version: current.to_string(),
                available_version: latest.to_string(),
                source_id: SourceId::cargo(),
                size: Default::default(),
            })
        })
        .collect()
}

/// Run through `cargo`: called directly, the binary expects `install-update`
/// as its own first argument.
pub fn update_command() -> Vec<String> {
    vec![
        "cargo".to_string(),
        "install-update".to_string(),
        "-a".to_string(),
    ]
}

/// Empty when `cargo-update` is not installed.
pub fn scan_updates(runner: &dyn CommandRunner) -> Result<Vec<PendingUpdate>, ProviderError> {
    if !crate::providers::binary_on_path(INSTALL_UPDATE_BIN) {
        return Ok(Vec::new());
    }
    let out = runner
        .run("cargo", &["install-update", "--list"])
        .map_err(|source| ProviderError::Exec {
            program: "cargo".to_string(),
            source,
        })?;
    if out.exit_code != 0 {
        return Err(ProviderError::CommandFailed {
            program: "cargo install-update --list".to_string(),
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    Ok(parse_updates(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRATES: &str = include_str!("../../tests/fixtures/cargo/crates.toml");

    #[test]
    fn a_real_record_lists_crates_with_the_binaries_they_installed() {
        let pkgs = parse_installed(CRATES).expect("parses");
        assert_eq!(pkgs.len(), 5);
        let names: Vec<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["eza", "paclens", "ripgrep", "soundviz", "tack"]);

        let rg = pkgs.iter().find(|p| p.name == "ripgrep").expect("ripgrep");
        assert_eq!(rg.version, "14.1.1");
        assert_eq!(rg.provides, ["rg"], "the binary is what the user types");
        assert_eq!(rg.source_id, SourceId::cargo());
        assert_eq!(rg.install_reason, InstallReason::Explicit);
    }

    #[test]
    fn path_and_git_installs_are_flagged_as_having_no_upstream() {
        let pkgs = parse_installed(CRATES).expect("parses");
        let unversionable: Vec<&str> = pkgs
            .iter()
            .filter(|p| p.foreign)
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(unversionable, ["eza", "paclens", "soundviz", "tack"]);
        let rg = pkgs.iter().find(|p| p.name == "ripgrep").expect("ripgrep");
        assert!(!rg.foreign, "a registry crate can be compared");
    }

    #[test]
    fn a_key_that_does_not_parse_is_skipped_rather_than_guessed_at() {
        let text =
            "[v1]\n\"nonsense\" = [\"x\"]\n\"ok 1.0.0 (registry+https://example)\" = [\"ok\"]\n";
        let pkgs = parse_installed(text).expect("parses");
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].name, "ok");
    }

    #[test]
    fn an_empty_record_is_an_empty_source_not_a_failure() {
        assert!(parse_installed("[v1]\n").expect("parses").is_empty());
    }

    #[test]
    fn a_record_that_is_not_toml_at_all_is_an_error_worth_reporting() {
        assert!(parse_installed("<<<not toml>>>").is_err());
    }

    #[test]
    fn only_the_rows_needing_an_update_count_as_updates() {
        let stdout = "\
Package  Installed  Latest   Needs update
ripgrep  14.1.1     14.1.2   Yes
eza      0.20.1     0.20.1   No
tack     0.8.2      -        No

";
        let ups = parse_updates(stdout);
        assert_eq!(ups.len(), 1);
        assert_eq!(ups[0].package_name, "ripgrep");
        assert_eq!(ups[0].current_version, "14.1.1");
        assert_eq!(ups[0].available_version, "14.1.2");
        assert_eq!(ups[0].source_id, SourceId::cargo());
    }

    #[test]
    fn the_update_command_is_never_privileged() {
        assert_eq!(update_command(), ["cargo", "install-update", "-a"]);
    }
}
