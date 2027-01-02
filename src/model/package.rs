use serde::{Deserialize, Serialize};

use super::SourceId;

/// For flatpak, `name` is the application id and `description` the display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub source_id: SourceId,
    pub install_reason: InstallReason,
    pub size_bytes: Option<u64>,
    pub description: Option<String>,
    pub depends_on: Vec<String>,
    pub required_by: Vec<String>,
    pub optional_deps: Vec<String>,
    pub provides: Vec<String>,
    #[serde(default)]
    pub runtime: bool,
    /// Full ID/architecture/branch, independent of the display version.
    #[serde(default)]
    pub flatpak_ref: Option<String>,
    /// As Flatpak reports it, including named system installations.
    #[serde(default)]
    pub installation: Option<String>,
    /// `None` for anything but flatpak.
    #[serde(default)]
    pub scope: Option<super::FlatpakScope>,
    /// In no configured sync database (`pacman -Qm`). Not the same as "from the AUR":
    /// a removed repo leaves its packages foreign.
    #[serde(default)]
    pub foreign: bool,
    /// "Validated By" named a signature. Locally built packages have none.
    #[serde(default)]
    pub signed: bool,
    /// `None` for makepkg's default, `Unknown Packager`.
    #[serde(default)]
    pub packager: Option<String>,
    /// `(repo, version)` of the best repo offer. `None` when no repo has the package
    /// or when it equals the installed version.
    #[serde(default)]
    pub repo_version: Option<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallReason {
    Explicit,
    Dependency,
    /// The source does not record it (e.g. flatpak).
    Unknown,
}

impl Package {
    /// From a source that knows a name and a version; what it lists was asked for by name.
    pub fn listed(source_id: SourceId, name: String, version: String) -> Self {
        Package {
            name,
            version,
            source_id,
            install_reason: InstallReason::Explicit,
            size_bytes: None,
            description: None,
            depends_on: Vec::new(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: Vec::new(),
            runtime: false,
            flatpak_ref: None,
            installation: None,
            scope: None,
            foreign: false,
            signed: false,
            packager: None,
            repo_version: None,
        }
    }
}

/// One Flatpak runtime, as flatpak lists it for removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRef {
    /// "user", "system" or a named installation.
    pub installation: String,
    pub name: String,
    /// Empty: this machine's own, which flatpak leaves out.
    #[serde(default)]
    pub arch: String,
    pub branch: String,
}

impl RuntimeRef {
    pub fn title(&self) -> String {
        format!("{} {}", self.name, self.branch)
    }

    pub fn is(&self, pkg: &Package) -> bool {
        // "org.gnome.Platform/x86_64/50"
        let own = match std::env::consts::ARCH {
            "x86" => "i386",
            arch => arch,
        };
        let mut parts = pkg.flatpak_ref.as_deref().unwrap_or_default().rsplit('/');
        let (branch, arch) = (parts.next(), parts.next());
        pkg.runtime
            && pkg.name == self.name
            && pkg.installation.as_deref() == Some(&self.installation)
            && branch == Some(&self.branch)
            && arch
                == Some(if self.arch.is_empty() {
                    own
                } else {
                    &self.arch
                })
    }
}
