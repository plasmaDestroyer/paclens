//! Sources with one scan call and one unprivileged update command that asks nothing.

use crate::config::Config;
use crate::model::{Package, PendingUpdate, SourceId, SourceKind};
use crate::providers::{CommandRunner, ProviderError};

pub type Scan = fn(&dyn CommandRunner) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError>;

pub struct SimpleSource {
    pub id: &'static str,
    pub kind: SourceKind,
    pub bin: &'static str,
    pub enabled: fn(&Config) -> bool,
    pub scan: Scan,
    /// `None` for a report-only source, which the plan skips.
    pub update: Option<fn() -> Vec<String>>,
    /// Refreshes the cached index the scan reads, so its counts are only a floor.
    /// `None` when the scan asks upstream.
    pub refresh: Option<&'static str>,
}

impl SimpleSource {
    pub fn on_path(&self) -> bool {
        match self.kind {
            SourceKind::GearLever => super::gearlever::bin().is_some(),
            _ => super::binary_on_path(self.bin),
        }
    }

    pub fn source_id(&self) -> SourceId {
        SourceId(self.id.to_string())
    }
}

pub const SIMPLE: &[SimpleSource] = &[
    SimpleSource {
        id: "rustup",
        kind: SourceKind::Rustup,
        bin: super::rustup::RUSTUP_BIN,
        enabled: |c| c.sources.rustup,
        scan: super::rustup::scan,
        update: Some(super::rustup::update_command),
        refresh: None,
    },
    SimpleSource {
        id: "brew",
        kind: SourceKind::Brew,
        bin: super::brew::BREW_BIN,
        enabled: |c| c.sources.brew,
        scan: super::brew::scan,
        update: Some(super::brew::update_command),
        refresh: Some("brew update"),
    },
    SimpleSource {
        id: "uv",
        kind: SourceKind::Uv,
        bin: super::uv::UV_BIN,
        enabled: |c| c.sources.uv,
        scan: super::uv::scan,
        update: Some(super::uv::update_command),
        refresh: None,
    },
    SimpleSource {
        id: "pipx",
        kind: SourceKind::Pipx,
        bin: "pipx",
        enabled: |c| c.sources.pipx,
        scan: super::pipx::scan,
        update: Some(|| vec!["pipx".into(), "upgrade-all".into()]),
        refresh: None,
    },
    SimpleSource {
        id: "gobin",
        kind: SourceKind::GoBin,
        bin: super::gobin::GO_BIN,
        enabled: |c| c.sources.gobin,
        scan: super::gobin::scan,
        update: Some(super::gobin::update_command),
        refresh: None,
    },
    SimpleSource {
        id: "npm",
        kind: SourceKind::Npm,
        bin: super::npm::NPM_BIN,
        enabled: |c| c.sources.npm,
        scan: super::npm::scan,
        update: Some(|| vec!["npm".into(), "update".into(), "-g".into()]),
        refresh: None,
    },
    SimpleSource {
        id: "pnpm",
        kind: SourceKind::Pnpm,
        bin: "pnpm",
        enabled: |c| c.sources.pnpm,
        scan: super::pnpm::scan,
        update: Some(super::pnpm::update_command),
        refresh: None,
    },
    SimpleSource {
        id: "gh",
        kind: SourceKind::Gh,
        bin: "gh",
        enabled: |c| c.sources.gh,
        scan: super::gh::scan,
        update: Some(super::gh::update_command),
        refresh: None,
    },
    SimpleSource {
        id: "mise",
        kind: SourceKind::Mise,
        bin: "mise",
        enabled: |c| c.sources.mise,
        scan: super::mise::scan,
        update: Some(super::mise::update_command),
        refresh: None,
    },
    SimpleSource {
        id: "podman",
        kind: SourceKind::Podman,
        bin: "podman",
        enabled: |c| c.sources.podman,
        scan: super::podman::scan,
        update: Some(super::podman::update_command),
        refresh: None,
    },
    SimpleSource {
        id: "gearlever",
        kind: SourceKind::GearLever,
        bin: "gearlever",
        enabled: |c| c.sources.gearlever,
        scan: super::gearlever::scan,
        update: Some(super::gearlever::update_command),
        refresh: None,
    },
    SimpleSource {
        id: "fwupd",
        kind: SourceKind::Fwupd,
        bin: super::fwupd::FWUPD_BIN,
        enabled: |c| c.sources.fwupd,
        scan: super::fwupd::scan,
        update: None,
        refresh: Some("fwupdmgr refresh"),
    },
];

pub fn for_kind(kind: &SourceKind) -> Option<&'static SimpleSource> {
    SIMPLE.iter().find(|s| &s.kind == kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cached_index_sources_name_a_refresh() {
        let cached: Vec<_> = SIMPLE
            .iter()
            .filter(|s| s.refresh.is_some())
            .map(|s| s.id)
            .collect();
        assert_eq!(cached, ["brew", "fwupd"]);
    }

    #[test]
    fn every_row_is_its_own_source() {
        for (i, a) in SIMPLE.iter().enumerate() {
            assert_eq!(for_kind(&a.kind).map(|s| s.id), Some(a.id));
            assert!(
                SIMPLE[i + 1..].iter().all(|b| b.id != a.id),
                "{} twice",
                a.id
            );
        }
    }
}
