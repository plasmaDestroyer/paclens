//! User pipx environments. A broken interpreter can disappear from list
//! entirely. The outdated report identifies the missing environment.
use super::{CommandRunner, ProviderError, checked};
use crate::model::{InstallReason, Package, PendingUpdate, SourceId};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Inventory {
    venvs: BTreeMap<String, Venv>,
}
#[derive(Deserialize)]
struct Venv {
    metadata: Metadata,
}
#[derive(Deserialize)]
struct Metadata {
    python_version: String,
    main_package: Main,
}
#[derive(Deserialize)]
struct Main {
    package_version: String,
    apps: Vec<String>,
}
#[derive(Deserialize)]
struct Report {
    data: Data,
    errors: Vec<Problem>,
    status: String,
}
#[derive(Deserialize)]
struct Data {
    packages: Vec<Outdated>,
    packages_checked: usize,
    skipped: Vec<serde_json::Value>,
}
#[derive(Deserialize)]
struct Outdated {
    environment: String,
    version: String,
    latest_version: String,
}
#[derive(Deserialize)]
struct Problem {
    environment: Option<String>,
    message: String,
}

fn updates(runner: &dyn CommandRunner, packages: &[Package]) -> Result<Vec<PendingUpdate>, String> {
    let out = checked(
        runner,
        "pipx",
        &["list", "--skip-maintenance", "--json", "--outdated"],
        1,
    )
    .map_err(|e| e.to_string())?;
    let report: Report =
        serde_json::from_str(&out.stdout).map_err(|_| "pipx update detection unavailable")?;
    if !report.errors.is_empty() {
        return Err(report
            .errors
            .iter()
            .map(|e| {
                let reason = if e.message.contains("Invalid python interpreter") {
                    "invalid Python interpreter"
                } else {
                    "update check failed"
                };
                format!("{}: {reason}", e.environment.as_deref().unwrap_or("pipx"))
            })
            .collect::<Vec<_>>()
            .join(", "));
    }
    let data = report.data;
    if out.exit_code != 0
        || report.status != "success"
        || !data.skipped.is_empty()
        || data.packages_checked != packages.len()
    {
        return Err("incomplete pipx update check".into());
    }
    data.packages
        .into_iter()
        .map(|u| {
            if !packages
                .iter()
                .any(|p| p.name == u.environment && p.version == u.version)
            {
                return Err("pipx inventory changed during check".into());
            }
            Ok(PendingUpdate {
                source_id: SourceId::pipx(),
                package_name: u.environment,
                current_version: u.version,
                available_version: u.latest_version,
                size: Default::default(),
            })
        })
        .collect()
}

pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let out = match checked(runner, "pipx", &["list", "--skip-maintenance", "--json"], 1) {
        Err(ProviderError::Exec { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(Default::default());
        }
        result => result?,
    };
    let inventory: Inventory =
        serde_json::from_str(&out.stdout).map_err(|e| ProviderError::Incomplete {
            packages: vec![],
            reason: format!("invalid pipx inventory: {e}"),
        })?;
    let packages: Vec<_> = inventory
        .venvs
        .into_iter()
        .map(|(name, v)| {
            let m = v.metadata;
            Package {
                name,
                version: m.main_package.package_version,
                source_id: SourceId::pipx(),
                description: Some(format!("pipx venv: {}", m.python_version)),
                provides: m.main_package.apps,
                install_reason: InstallReason::Explicit,
                size_bytes: None,
                depends_on: vec![],
                required_by: vec![],
                optional_deps: vec![],
                runtime: false,
                scope: None,
                foreign: false,
                signed: false,
                packager: None,
                installation: None,
                flatpak_ref: None,
                repo_version: None,
            }
        })
        .collect();
    match updates(runner, &packages) {
        Ok(found) if out.exit_code == 0 => Ok((packages, found)),
        result => Err(ProviderError::Incomplete {
            packages,
            reason: result
                .err()
                .unwrap_or_else(|| "pipx inventory incomplete".into()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;
    const LIST: &str = "pipx list --skip-maintenance --json";
    const OLD: &str = "pipx list --skip-maintenance --json --outdated";
    const APPS: &str = include_str!("../../tests/fixtures/pipx/list.json");
    #[test]
    fn pipx_lists_venv_python_and_new_version() {
        let r = MockRunner::new().with(LIST, APPS, 0).with(
            OLD,
            include_str!("../../tests/fixtures/pipx/old.json"),
            0,
        );
        let (p, u) = scan(&r).unwrap();
        assert_eq!(p[0].provides, ["cowsay"]);
        assert_eq!(
            p[0].description.as_deref(),
            Some("pipx venv: Python 3.15.0rc2")
        );
        assert_eq!(u[0].available_version, "6.1");
    }
    #[test]
    fn broken_python_is_named_even_when_list_omits_it() {
        let r = MockRunner::new()
            .with(
                LIST,
                include_str!("../../tests/fixtures/pipx/broken.json"),
                0,
            )
            .with(OLD, include_str!("../../tests/fixtures/pipx/stale.json"), 0);
        assert!(
            scan(&r)
                .unwrap_err()
                .to_string()
                .contains("cowsay: invalid Python interpreter")
        );
    }
    #[test]
    fn missing_pipx_is_empty_but_missing_check_retains_inventory() {
        assert_eq!(scan(&MockRunner::new()).unwrap(), Default::default());
        let Err(ProviderError::Incomplete { packages, .. }) =
            scan(&MockRunner::new().with(LIST, APPS, 0))
        else {
            panic!()
        };
        assert_eq!(packages.len(), 1);
    }
}
