//! AppImages that Gear Lever looks after. One it cannot check says so in its description.

use serde::Deserialize;

use super::{CommandRunner, ProviderError, binary_on_path, checked, with_updates};
use crate::model::{Package, PendingUpdate, SourceId, UpdateSize};

const NATIVE: &str = "gearlever";
/// Flatpak puts this on PATH.
const FLATPAK: &str = "it.mijorus.gearlever";

pub fn bin() -> Option<&'static str> {
    [NATIVE, FLATPAK].into_iter().find(|b| binary_on_path(b))
}

/// `--yes` skips its one question. Without `--force` it leaves a running app alone.
pub fn update_command() -> Vec<String> {
    [bin().unwrap_or(NATIVE), "--update", "--all", "--yes"]
        .map(String::from)
        .into()
}

#[derive(Deserialize)]
struct Installed {
    installed: Vec<App>,
}

#[derive(Deserialize)]
struct Updates {
    updates: Vec<App>,
}

#[derive(Deserialize)]
struct App {
    name: String,
    path: String,
    current_version: Option<String>,
    available_version: Option<String>,
    download_size: Option<u64>,
    /// Where updates come from. Many AppImages name nobody.
    manager: Option<String>,
}

impl App {
    /// The file's own name: the title carries the version.
    fn id(&self) -> String {
        let file = self.path.rsplit('/').next().unwrap_or(&self.path);
        file.strip_suffix(".appimage").unwrap_or(file).to_string()
    }
}

fn id() -> SourceId {
    SourceId("gearlever".into())
}

pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    scan_with(runner, bin().unwrap_or(NATIVE))
}

fn scan_with(
    runner: &dyn CommandRunner,
    bin: &str,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let out = checked(runner, bin, &["--list-installed", "--json"], 0)?;
    let apps: Installed = super::json("Gear Lever", &out.stdout)?;
    let packages: Vec<Package> = apps
        .installed
        .into_iter()
        .map(|app| Package {
            description: Some(match app.manager {
                Some(_) => app.name.clone(),
                None => format!("{}: names no place to update from", app.name),
            }),
            ..Package::listed(id(), app.id(), app.current_version.unwrap_or_default())
        })
        .collect();
    if packages.is_empty() {
        return Ok(Default::default());
    }
    with_updates(packages, updates(runner, bin))
}

fn updates(runner: &dyn CommandRunner, bin: &str) -> Result<Vec<PendingUpdate>, ProviderError> {
    let out = checked(runner, bin, &["--list-updates", "--json"], 0)?;
    // A server that did not answer leaves the app out, says so on stderr and still exits 0.
    if let Some(failed) = out.stderr.lines().find(|l| l.contains("Error")) {
        return Err(ProviderError::Incomplete {
            packages: Vec::new(),
            reason: failed.trim().to_string(),
        });
    }
    let found: Updates = super::json("Gear Lever", &out.stdout)?;
    let rows = found.updates.into_iter().map(|app| PendingUpdate {
        package_name: app.id(),
        current_version: app.current_version.unwrap_or_default(),
        available_version: app.available_version.unwrap_or_default(),
        source_id: id(),
        size: UpdateSize {
            download: app.download_size,
            net: None,
        },
    });
    Ok(rows.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    const LIST: &str = "gearlever --list-installed --json";
    const UPDATES: &str = "gearlever --list-updates --json";
    const INSTALLED: &str = include_str!("../../tests/fixtures/gearlever/installed.json");

    #[test]
    fn an_appimage_goes_by_its_file_name() {
        let found = include_str!("../../tests/fixtures/gearlever/updates.json");
        let runner = MockRunner::new()
            .with(LIST, INSTALLED, 0)
            .with(UPDATES, found, 0);
        let (packages, updates) = scan_with(&runner, NATIVE).unwrap();
        assert_eq!(
            (&*packages[0].name, &*packages[0].version),
            ("neovim", "v0.11.0")
        );
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].package_name, "neovim");
        assert_eq!(updates[0].available_version, "", "it does not say which");
    }

    #[test]
    fn a_server_that_refuses_is_not_up_to_date() {
        let limit = "403 Client Error: rate limit exceeded for url: https://api.github.com/x";
        let runner = MockRunner::new()
            .with(LIST, INSTALLED, 0)
            .fails(UPDATES, limit, 0);
        let Err(ProviderError::Incomplete { packages, reason }) = scan_with(&runner, NATIVE) else {
            panic!("an empty list with an error is no answer");
        };
        assert_eq!(packages.len(), 1);
        assert_eq!(reason, limit);
    }

    #[test]
    fn without_appimages_no_server_is_asked() {
        let empty = r#"{"schema_version": 1, "installed": []}"#;
        let runner = MockRunner::new().with(LIST, empty, 0);
        assert_eq!(scan_with(&runner, NATIVE).unwrap(), Default::default());
    }
}
