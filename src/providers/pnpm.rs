//! Packages installed with `pnpm add -g`. They live in the user's own folder, so no root.

use serde::Deserialize;
use std::collections::BTreeMap;

use super::{CommandRunner, ProviderError, checked, with_updates};
use crate::model::{Package, PendingUpdate, SourceId};

/// Without `--latest` pnpm stays inside the range a package was installed with.
pub fn update_command() -> Vec<String> {
    ["pnpm", "update", "-g", "--latest"]
        .map(String::from)
        .into()
}

#[derive(Deserialize)]
struct Folder {
    #[serde(default)]
    dependencies: BTreeMap<String, Installed>,
}

#[derive(Deserialize)]
struct Installed {
    version: String,
}

#[derive(Deserialize)]
struct Outdated {
    current: String,
    latest: String,
}

pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let out = checked(runner, "pnpm", &["list", "-g", "--json"], 0)?;
    let folders: Vec<Folder> = super::json("pnpm list", &out.stdout)?;
    let id = || SourceId("pnpm".into());
    let packages: Vec<Package> = folders
        .into_iter()
        .flat_map(|f| f.dependencies)
        .map(|(name, p)| Package::listed(id(), name, p.version))
        .collect();
    if packages.is_empty() {
        return Ok(Default::default());
    }
    with_updates(packages, updates(runner))
}

fn updates(runner: &dyn CommandRunner) -> Result<Vec<PendingUpdate>, ProviderError> {
    // 1 means something is outdated.
    let out = checked(runner, "pnpm", &["outdated", "-g", "--format", "json"], 1)?;
    let found: BTreeMap<String, Outdated> = super::json("pnpm outdated", &out.stdout)?;
    Ok(found
        .into_iter()
        .map(|(name, o)| PendingUpdate {
            package_name: name,
            current_version: o.current,
            available_version: o.latest,
            source_id: SourceId("pnpm".into()),
            size: Default::default(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    const LIST: &str = include_str!("../../tests/fixtures/pnpm/list.json");
    const OUTDATED: &str = include_str!("../../tests/fixtures/pnpm/outdated.json");

    #[test]
    fn an_outdated_package_is_no_failure() {
        let runner = MockRunner::new().with("pnpm list -g --json", LIST, 0).with(
            "pnpm outdated -g --format json",
            OUTDATED,
            1,
        );
        let (packages, updates) = scan(&runner).unwrap();
        let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["@antfu/ni", "cowsay", "is-odd"]);
        let updates: Vec<_> = updates
            .iter()
            .map(|u| (&*u.package_name, &*u.current_version, &*u.available_version))
            .collect();
        assert_eq!(
            updates,
            [
                ("@antfu/ni", "0.21.0", "30.7.0"),
                ("cowsay", "1.5.0", "1.6.0")
            ]
        );
    }

    #[test]
    fn nothing_installed_asks_no_server() {
        let empty = r#"[{"path": "/home/u/pnpm/global/v11", "private": true, "dependencies": {}}]"#;
        let runner = MockRunner::new().with("pnpm list -g --json", empty, 0);
        assert_eq!(scan(&runner).unwrap(), Default::default());
    }

    #[test]
    fn a_failed_check_keeps_the_list() {
        let runner = MockRunner::new().with("pnpm list -g --json", LIST, 0).with(
            "pnpm outdated -g --format json",
            "",
            1,
        );
        let Err(ProviderError::Incomplete { packages, .. }) = scan(&runner) else {
            panic!("no answer is not up to date");
        };
        assert_eq!(packages.len(), 3);
    }
}
