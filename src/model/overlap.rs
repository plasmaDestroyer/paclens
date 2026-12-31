use std::path::PathBuf;

use crate::model::{Confidence, SourceId};

#[derive(Clone, serde::Serialize)]
pub struct OverlapCandidate {
    pub display_name: String,
    pub native_package: Option<PackageRef>,
    pub flatpak_app: Option<PackageRef>,
    pub match_method: MatchMethod,
    pub confidence: Confidence,
    pub tradeoff: Tradeoff,
}

impl OverlapCandidate {
    /// The same two installs, whatever versions they are at now.
    pub fn same(&self, other: &Self) -> bool {
        let id = |side: &Option<PackageRef>| {
            side.as_ref().map(|p| {
                (
                    p.name.clone(),
                    p.source_id.clone(),
                    p.installation.clone(),
                    p.flatpak_ref.clone(),
                )
            })
        };
        id(&self.native_package) == id(&other.native_package)
            && id(&self.flatpak_app) == id(&other.flatpak_app)
    }
}

#[derive(Clone, serde::Serialize)]
pub struct PackageRef {
    pub installation: Option<String>,
    pub flatpak_ref: Option<String>,
    pub name: String,
    pub version: String,
    pub source_id: SourceId,
    /// `None` for anything but flatpak.
    pub scope: Option<super::FlatpakScope>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMethod {
    KnownMap,
    ReverseDnsSuffix,
    DisplayNameMatch,
}

impl std::fmt::Display for MatchMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            MatchMethod::KnownMap => "known map",
            MatchMethod::ReverseDnsSuffix => "reverse-DNS suffix",
            MatchMethod::DisplayNameMatch => "display-name match",
        })
    }
}

#[derive(Clone, Default, serde::Serialize)]
pub struct Tradeoff {
    pub flatpak_profile_path: Option<PathBuf>,
    pub native_version: Option<String>,
    pub flatpak_version: Option<String>,
    pub flatpak_profile_size_bytes: Option<u64>,
    pub likely_primary: PrimaryHeuristic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryHeuristic {
    Native,
    Flatpak,
    #[default]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_methods_display_for_the_report() {
        assert_eq!(MatchMethod::KnownMap.to_string(), "known map");
        assert_eq!(
            MatchMethod::ReverseDnsSuffix.to_string(),
            "reverse-DNS suffix"
        );
        assert_eq!(
            MatchMethod::DisplayNameMatch.to_string(),
            "display-name match"
        );
    }

    #[test]
    fn tradeoff_defaults_to_unknown_primary() {
        assert_eq!(
            Tradeoff::default().likely_primary,
            PrimaryHeuristic::Unknown
        );
    }
}
