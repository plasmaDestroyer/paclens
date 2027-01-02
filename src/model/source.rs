use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// One id per tool that updates packages. Flatpak's user and system scope are one source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SourceId(pub String);

impl SourceId {
    pub fn pacman() -> Self {
        SourceId("pacman".to_string())
    }

    pub fn aur() -> Self {
        SourceId("aur".to_string())
    }

    pub fn flatpak() -> Self {
        SourceId("flatpak".to_string())
    }

    pub fn cargo() -> Self {
        SourceId("cargo".to_string())
    }

    pub fn rustup() -> Self {
        SourceId("rustup".to_string())
    }

    pub fn pipx() -> Self {
        SourceId("pipx".into())
    }
    pub fn uv() -> Self {
        SourceId("uv".to_string())
    }

    pub fn gobin() -> Self {
        SourceId("gobin".to_string())
    }

    pub fn npm() -> Self {
        SourceId("npm".to_string())
    }

    pub fn fwupd() -> Self {
        SourceId("fwupd".to_string())
    }

    pub fn brew() -> Self {
        SourceId("brew".to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Its packages are in the system's own database: one lock, one dependency graph, and no
    /// install while updates are pending.
    pub fn in_system_db(&self) -> bool {
        [Self::pacman(), Self::aur()].contains(self)
    }
}

impl std::fmt::Display for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub id: SourceId,
    pub kind: SourceKind,
    pub available: bool,
    pub last_scanned: Option<DateTime<Utc>>,
    /// False when update counts came from a possibly stale local index.
    #[serde(default = "default_true")]
    pub accurate_updates: bool,
    /// Counts from a failed scan are incomplete and must not be shown as zero.
    #[serde(default)]
    pub scan_error: Option<String>,
}

impl Source {
    pub fn unchecked(&self) -> bool {
        self.available && self.last_scanned.is_none()
    }
    pub fn updates_unknown(&self) -> bool {
        self.scan_error.is_some()
            || self.unchecked()
            || (self.last_scanned.is_some() && !self.available)
    }

    /// Read against a cached index, so the count is a floor: `N+`, never "up to date".
    pub fn counts_floor(&self) -> bool {
        self.available
            && !self.accurate_updates
            && self.scan_error.is_none()
            && self.last_scanned.is_some()
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceKind {
    Pacman,
    /// Foreign packages: installed through libalpm, updated by an AUR helper.
    Aur,
    Flatpak,
    Cargo,
    Rustup,
    Brew,
    Fwupd,
    /// Global npm packages the user installed; pacman's are left out.
    Npm,
    /// Binaries installed with `go install`.
    GoBin,
    Uv,
    Pipx,
    Pnpm,
    /// Extensions of the GitHub CLI.
    Gh,
    Mise,
    /// Containers podman updates by itself when told to.
    Podman,
    /// AppImages that Gear Lever looks after.
    GearLever,
}

/// Claim only what the source records: a wrong claim makes `why` state something false.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct SourceCapabilities {
    /// Edges the source itself reports. Flatpak's app → runtime edge is inferred, so not this.
    pub dependency_graph: bool,
    /// Also true where every install is explicit (cargo).
    pub install_reason: bool,
    pub orphans: bool,
    /// `None` where removal is not a one-liner: pacman removal has its own flows.
    pub removal_hint: Option<&'static str>,
}

impl SourceCapabilities {
    pub const UNKNOWN: SourceCapabilities = SourceCapabilities {
        dependency_graph: false,
        install_reason: false,
        orphans: false,
        removal_hint: None,
    };
}

impl SourceKind {
    pub fn capabilities(&self) -> SourceCapabilities {
        match self {
            SourceKind::Pacman | SourceKind::Aur => SourceCapabilities {
                dependency_graph: true,
                install_reason: true,
                orphans: true,
                removal_hint: None,
            },
            SourceKind::Flatpak => SourceCapabilities {
                dependency_graph: false,
                install_reason: false,
                // An unused runtime is not an orphan: flatpak records no install reason.
                orphans: false,
                removal_hint: Some("flatpak uninstall"),
            },
            // Every crate was asked for by name, so the reason is always "explicit".
            SourceKind::Cargo => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("cargo uninstall"),
            },
            // brew knows dependencies and "on request", but paclens does not ask yet.
            SourceKind::Brew => SourceCapabilities {
                dependency_graph: false,
                install_reason: false,
                orphans: false,
                removal_hint: Some("brew uninstall"),
            },
            SourceKind::Pipx => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("pipx uninstall"),
            },
            SourceKind::Uv => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("uv tool uninstall"),
            },
            // Removal is deleting the file; there is no tool to name.
            SourceKind::GoBin => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: None,
            },
            SourceKind::Npm => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("npm uninstall -g"),
            },
            SourceKind::Pnpm => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("pnpm remove -g"),
            },
            SourceKind::Gh => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("gh extension remove"),
            },
            SourceKind::Mise => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("mise uninstall"),
            },
            SourceKind::GearLever => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("gearlever --remove"),
            },
            // A container is a unit file of yours.
            SourceKind::Podman => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: None,
            },
            SourceKind::Fwupd => SourceCapabilities {
                dependency_graph: false,
                install_reason: false,
                orphans: false,
                removal_hint: None,
            },
            SourceKind::Rustup => SourceCapabilities {
                dependency_graph: false,
                install_reason: true,
                orphans: false,
                removal_hint: Some("rustup toolchain uninstall"),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlatpakScope {
    User,
    System,
}

impl FlatpakScope {
    pub fn label(self) -> &'static str {
        match self {
            FlatpakScope::User => "user",
            FlatpakScope::System => "system",
        }
    }

    pub fn flag(self) -> &'static str {
        match self {
            FlatpakScope::User => "--user",
            FlatpakScope::System => "--system",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpm_sources_answer_the_dependency_questions_and_flatpak_does_not() {
        let alpm = SourceKind::Pacman.capabilities();
        assert!(alpm.dependency_graph && alpm.install_reason && alpm.orphans);
        assert_eq!(alpm.removal_hint, None, "removal is not a one-liner here");
        assert_eq!(
            SourceKind::Aur.capabilities(),
            alpm,
            "the AUR is libalpm too; it differs in who updates it"
        );

        let flatpak = SourceKind::Flatpak.capabilities();
        assert!(!flatpak.dependency_graph);
        assert!(!flatpak.install_reason);
        assert!(!flatpak.orphans);
        assert_eq!(flatpak.removal_hint, Some("flatpak uninstall"));
    }

    #[test]
    fn an_unknown_source_claims_nothing() {
        let unknown = SourceCapabilities::UNKNOWN;
        assert!(!unknown.dependency_graph);
        assert!(!unknown.install_reason);
        assert!(!unknown.orphans);
        assert_eq!(unknown.removal_hint, None);
    }

    #[test]
    fn source_id_constructors_use_canonical_strings() {
        assert_eq!(SourceId::pacman().as_str(), "pacman");
        assert_eq!(SourceId::aur().as_str(), "aur");
        assert_eq!(SourceId::flatpak().as_str(), "flatpak");
        assert_eq!(SourceId::cargo().as_str(), "cargo");
    }

    #[test]
    fn cargo_has_no_dependency_data_but_does_know_why_a_crate_is_there() {
        let caps = SourceKind::Cargo.capabilities();
        assert!(!caps.dependency_graph);
        assert!(caps.install_reason);
        assert!(!caps.orphans);
        assert_eq!(caps.removal_hint, Some("cargo uninstall"));
    }

    #[test]
    fn source_id_display_matches_inner() {
        assert_eq!(SourceId::flatpak().to_string(), "flatpak");
    }

    #[test]
    fn one_id_per_tool_that_updates() {
        let ids = [SourceId::pacman(), SourceId::aur(), SourceId::flatpak()];
        assert!(
            ids.iter().all(|id| !id.as_str().contains('-')),
            "a scoped id is a predicate waiting to be forgotten"
        );
    }

    #[test]
    fn counts_floor_needs_a_settled_working_cached_source() {
        let s = Source {
            id: SourceId::brew(),
            kind: SourceKind::Brew,
            available: true,
            last_scanned: Some(chrono::Utc::now()),
            accurate_updates: false,
            scan_error: None,
        };
        assert!(s.counts_floor());
        assert!(
            !Source {
                accurate_updates: true,
                ..s.clone()
            }
            .counts_floor()
        );
        assert!(
            !Source {
                last_scanned: None,
                ..s.clone()
            }
            .counts_floor()
        );
        assert!(
            !Source {
                available: false,
                ..s.clone()
            }
            .counts_floor()
        );
        assert!(
            !Source {
                scan_error: Some("x".into()),
                ..s
            }
            .counts_floor()
        );
    }
}
