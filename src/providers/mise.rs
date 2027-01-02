//! Tools from mise's global config. `--global`, or the folder paclens runs in would change the
//! answer.

use serde::Deserialize;
use std::collections::BTreeMap;

use super::{CommandRunner, ProviderError, checked, with_updates};
use crate::model::{Package, PendingUpdate, SourceId};

/// Never `--bump`: it rewrites the config. So `node = "20"` stays on 20.
pub fn update_command() -> Vec<String> {
    ["mise", "upgrade", "--global"].map(String::from).into()
}

fn id() -> SourceId {
    SourceId("mise".into())
}

#[derive(Deserialize)]
struct Installed {
    version: String,
}

#[derive(Deserialize)]
struct Outdated {
    current: Option<String>,
    latest: String,
}

pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let out = checked(runner, "mise", &["ls", "--installed", "--json"], 0)?;
    let tools: BTreeMap<String, Vec<Installed>> = super::json("mise ls", &out.stdout)?;
    let packages: Vec<Package> = tools
        .into_iter()
        .map(|(name, all)| {
            let versions: Vec<String> = all.into_iter().map(|v| v.version).collect();
            Package::listed(id(), name, versions.join(", "))
        })
        .collect();
    if packages.is_empty() {
        return Ok(Default::default());
    }
    with_updates(packages, updates(runner))
}

fn updates(runner: &dyn CommandRunner) -> Result<Vec<PendingUpdate>, ProviderError> {
    let out = checked(runner, "mise", &["outdated", "--global", "--json"], 0)?;
    let found: BTreeMap<String, Outdated> = super::json("mise outdated", &out.stdout)?;
    Ok(found
        .into_iter()
        // In the config but never installed: that is an install, not an update.
        .filter_map(|(name, o)| {
            Some(PendingUpdate {
                package_name: name,
                current_version: o.current?,
                available_version: o.latest,
                source_id: id(),
                size: Default::default(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    #[test]
    fn a_tool_lists_once_with_all_its_versions() {
        let list = include_str!("../../tests/fixtures/mise/ls.json");
        let outdated = include_str!("../../tests/fixtures/mise/outdated.json");
        let runner = MockRunner::new()
            .with("mise ls --installed --json", list, 0)
            .with("mise outdated --global --json", outdated, 0);
        let (packages, updates) = scan(&runner).unwrap();
        let rows: Vec<_> = packages.iter().map(|p| (&*p.name, &*p.version)).collect();
        assert_eq!(rows, [("jq", "1.6, 1.7.1"), ("ripgrep", "14.0.3")]);
        let new: Vec<_> = updates
            .iter()
            .map(|u| (&*u.package_name, &*u.available_version))
            .collect();
        assert_eq!(new, [("jq", "1.8.2"), ("ripgrep", "14.1.1")]);
    }

    #[test]
    fn no_tools_is_no_error() {
        let runner = MockRunner::new().with("mise ls --installed --json", "{}\n", 0);
        assert_eq!(scan(&runner).unwrap(), Default::default());
    }
}
