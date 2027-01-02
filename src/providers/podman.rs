//! Containers that asked for updates with `AutoUpdate=registry`, as a systemd unit of yours.

use serde::Deserialize;

use super::{CommandRunner, ProviderError, checked};
use crate::model::{Package, PendingUpdate, SourceId};

/// Restarts the units whose image changed.
pub fn update_command() -> Vec<String> {
    ["podman", "auto-update"].map(String::from).into()
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Row {
    container_name: String,
    image: String,
    updated: String,
}

/// One dry run is both lists. It knows that an image changed, not which version it has.
pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let args = ["auto-update", "--dry-run", "--format", "json"];
    let out = checked(runner, "podman", &args, 0)?;
    // With no such container it prints nothing at all.
    if out.stdout.trim().is_empty() {
        return Ok(Default::default());
    }
    let mut rows: Vec<Row> = super::json("podman auto-update", &out.stdout)?;
    rows.sort_by(|a, b| a.container_name.cmp(&b.container_name));
    let id = || SourceId("podman".into());
    let tag = |image: &str| {
        let name = image.rsplit('/').next().unwrap_or(image);
        name.split_once(':').map_or("", |(_, tag)| tag).to_string()
    };
    let updates = rows.iter().filter(|r| r.updated == "pending");
    let updates = updates.map(|r| PendingUpdate {
        package_name: r.container_name.clone(),
        current_version: tag(&r.image),
        available_version: String::new(),
        source_id: id(),
        size: Default::default(),
    });
    let updates = updates.collect();
    let packages = rows.into_iter().map(|r| Package {
        description: Some(r.image.clone()),
        ..Package::listed(id(), r.container_name, tag(&r.image))
    });
    Ok((packages.collect(), updates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    const KEY: &str = "podman auto-update --dry-run --format json";

    #[test]
    fn a_changed_image_is_an_update_without_a_version() {
        let text = include_str!("../../tests/fixtures/podman/dry_run.json");
        let (packages, updates) = scan(&MockRunner::new().with(KEY, text, 0)).unwrap();
        let rows: Vec<_> = packages.iter().map(|p| (&*p.name, &*p.version)).collect();
        assert_eq!(rows, [("systemd-new", "1.36"), ("systemd-old", "3.20")]);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].package_name, "systemd-old");
        assert_eq!(updates[0].available_version, "");
    }

    #[test]
    fn no_such_container_is_no_error() {
        let runner = MockRunner::new().with(KEY, "", 0);
        assert_eq!(scan(&runner).unwrap(), Default::default());
    }
}
