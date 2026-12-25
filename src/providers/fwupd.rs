//! Firmware through fwupd/LVFS (#15) — report-only, by design.
//!
//! A failed firmware flash can brick hardware, many need a reboot into a
//! special mode, and some cannot be undone. That is not an update to fold
//! into "update everything", so the plan never carries a firmware step; the
//! user runs `fwupdmgr update` themselves.

use crate::model::{InstallReason, Package, PendingUpdate, SourceId};
use crate::providers::{CommandRunner, ProviderError};
use serde::Deserialize;

pub const FWUPD_BIN: &str = "fwupdmgr";

#[derive(Deserialize, Default)]
struct Devices {
    #[serde(rename = "Devices")]
    devices: Vec<Device>,
}

#[derive(Deserialize)]
struct Device {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Version")]
    version: Option<String>,
    #[serde(rename = "Flags", default)]
    flags: Vec<String>,
    #[serde(rename = "Releases", default)]
    releases: Vec<Release>,
}

#[derive(Deserialize)]
struct Release {
    #[serde(rename = "Version")]
    version: String,
}

fn parse(stdout: &str) -> Result<Devices, ProviderError> {
    serde_json::from_str(stdout).map_err(|e| ProviderError::Incomplete {
        packages: vec![],
        reason: format!("invalid fwupd response: {e}"),
    })
}

/// `get-devices --json`: the devices fwupd can update, with their version.
fn parse_devices(stdout: &str) -> Result<Vec<Package>, ProviderError> {
    Ok(parse(stdout)?
        .devices
        .into_iter()
        .filter(|d| d.flags.iter().any(|f| f == "updatable"))
        .filter_map(|d| {
            Some(Package {
                version: d.version?.trim().to_string(),
                name: d.name,
                source_id: SourceId::fwupd(),
                install_reason: InstallReason::Unknown,
                size_bytes: None,
                description: None,
                depends_on: Vec::new(),
                required_by: Vec::new(),
                optional_deps: Vec::new(),
                provides: Vec::new(),
                runtime: false,
                scope: None,
                foreign: false,
                signed: false,
                packager: None,
                installation: None,
                flatpak_ref: None,
                repo_version: None,
            })
        })
        .collect())
}

/// `get-updates --json`: each device lists its releases newest first.
fn parse_updates(stdout: &str) -> Result<Vec<PendingUpdate>, ProviderError> {
    Ok(parse(stdout)?
        .devices
        .into_iter()
        .filter_map(|d| {
            Some(PendingUpdate {
                available_version: d.releases.first()?.version.clone(),
                current_version: d.version.unwrap_or_default().trim().to_string(),
                package_name: d.name,
                source_id: SourceId::fwupd(),
                size: Default::default(),
            })
        })
        .collect())
}

pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let out = runner
        .run(FWUPD_BIN, &["get-devices", "--json"])
        .map_err(|source| ProviderError::Exec {
            program: FWUPD_BIN.to_string(),
            source,
        })?;
    if out.exit_code != 0 {
        return Err(ProviderError::CommandFailed {
            program: "fwupdmgr get-devices".to_string(),
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    let result = super::checked(runner, FWUPD_BIN, &["get-updates", "--json"], 2)?;
    let updates = if result.exit_code == 2 {
        Vec::new()
    } else {
        parse_updates(&result.stdout)?
    };
    Ok((parse_devices(&out.stdout)?, updates))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICES: &str = r#"{"Devices":[
      {"Name":"12th Gen Intel Core","Version":"0x0000043b","Flags":["internal"]},
      {"Name":"2450 MTFDKBA1T0TFK","Version":"V5MA010 ","Flags":["internal","updatable"]},
      {"DeviceId":"a6c8","Plugin":"linux_display"},
      {"Name":"System Firmware","Version":"785","Flags":["updatable"]}]}"#;

    const UPDATES: &str = r#"{"Devices":[
      {"Name":"System Firmware","Version":"785","Flags":["updatable"],
       "Releases":[{"Version":"790","RemoteId":"lvfs"},{"Version":"788","RemoteId":"lvfs"}]}]}"#;

    #[test]
    fn only_updatable_devices_are_listed() {
        let p = parse_devices(DEVICES).unwrap();
        let got: Vec<_> = p
            .iter()
            .map(|p| (p.name.as_str(), p.version.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("2450 MTFDKBA1T0TFK", "V5MA010"),
                ("System Firmware", "785")
            ]
        );
    }

    #[test]
    fn the_newest_release_is_the_update() {
        let u = parse_updates(UPDATES).unwrap();
        assert_eq!(u.len(), 1);
        assert_eq!(
            (
                u[0].current_version.as_str(),
                u[0].available_version.as_str()
            ),
            ("785", "790")
        );
    }

    #[test]
    fn nothing_pending_is_empty_not_an_error() {
        let runner = crate::providers::test_support::MockRunner::new()
            .with("fwupdmgr get-devices --json", DEVICES, 0)
            .with("fwupdmgr get-updates --json", "{\"Devices\":[]}", 2);
        let (p, u) = scan(&runner).expect("scans");
        assert_eq!((p.len(), u.len()), (2, 0));
    }
    #[test]
    fn timeout_and_failed_partial_output_are_unknown() {
        for code in [i32::MIN, 3] {
            let runner = crate::providers::test_support::MockRunner::new()
                .with("fwupdmgr get-devices --json", DEVICES, 0)
                .with("fwupdmgr get-updates --json", UPDATES, code);
            assert!(scan(&runner).is_err());
        }
    }
    #[test]
    fn malformed_success_is_not_empty() {
        for bad in ["{", "{}"] {
            for (dev, up) in [(bad, UPDATES), (DEVICES, bad)] {
                let r = crate::providers::test_support::MockRunner::new()
                    .with("fwupdmgr get-devices --json", dev, 0)
                    .with("fwupdmgr get-updates --json", up, 0);
                assert!(scan(&r).is_err());
            }
        }
    }
}
