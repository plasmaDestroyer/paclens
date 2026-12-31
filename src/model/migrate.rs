use crate::model::Confidence;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ToFlatpak,
    ToNative,
}

impl Direction {
    pub fn flipped(self) -> Self {
        match self {
            Direction::ToFlatpak => Direction::ToNative,
            Direction::ToNative => Direction::ToFlatpak,
        }
    }

    pub fn target(&self) -> &'static str {
        match self {
            Direction::ToFlatpak => "flatpak",
            Direction::ToNative => "native",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Config,
    Data,
    Cache,
    /// A home dir outside XDG, e.g. `~/.mozilla`.
    Profile,
}

impl std::fmt::Display for PathKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PathKind::Config => "config",
            PathKind::Data => "data",
            PathKind::Cache => "cache",
            PathKind::Profile => "profile",
        })
    }
}

/// `None` bytes means the directory does not exist.
#[derive(Debug, Clone)]
pub struct PathMapping {
    pub kind: PathKind,
    pub native: String,
    pub flatpak: String,
    pub native_bytes: Option<u64>,
    pub flatpak_bytes: Option<u64>,
    /// `Confirmed` from the curated map, `Inferred` for guesses from the name.
    pub confidence: Confidence,
}

impl PathMapping {
    /// (from, from_bytes, to, to_bytes)
    pub fn endpoints(&self, direction: Direction) -> (&str, Option<u64>, &str, Option<u64>) {
        match direction {
            Direction::ToFlatpak => (
                &self.native,
                self.native_bytes,
                &self.flatpak,
                self.flatpak_bytes,
            ),
            Direction::ToNative => (
                &self.flatpak,
                self.flatpak_bytes,
                &self.native,
                self.native_bytes,
            ),
        }
    }
}

pub struct MigrationReport {
    pub display_name: String,
    pub direction: Direction,
    pub confidence: Confidence,
    pub mappings: Vec<PathMapping>,
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_flips_and_names_its_target() {
        assert_eq!(Direction::ToFlatpak.flipped(), Direction::ToNative);
        assert_eq!(Direction::ToNative.flipped(), Direction::ToFlatpak);
        assert_eq!(Direction::ToFlatpak.target(), "flatpak");
        assert_eq!(Direction::ToNative.target(), "native");
    }

    #[test]
    fn endpoints_swap_with_direction() {
        let m = PathMapping {
            kind: PathKind::Config,
            native: "~/.config/vlc".into(),
            flatpak: "~/.var/app/org.videolan.VLC/config/vlc".into(),
            native_bytes: Some(10),
            flatpak_bytes: None,
            confidence: Confidence::Inferred,
        };
        let (from, fb, to, tb) = m.endpoints(Direction::ToFlatpak);
        assert_eq!(from, "~/.config/vlc");
        assert_eq!(fb, Some(10));
        assert_eq!(to, "~/.var/app/org.videolan.VLC/config/vlc");
        assert_eq!(tb, None);
        let (from, fb, _, tb) = m.endpoints(Direction::ToNative);
        assert_eq!(from, "~/.var/app/org.videolan.VLC/config/vlc");
        assert_eq!(fb, None);
        assert_eq!(tb, Some(10));
    }

    #[test]
    fn path_kinds_display_lowercase() {
        assert_eq!(PathKind::Config.to_string(), "config");
        assert_eq!(PathKind::Data.to_string(), "data");
        assert_eq!(PathKind::Cache.to_string(), "cache");
        assert_eq!(PathKind::Profile.to_string(), "profile");
    }
}
