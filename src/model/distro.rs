use serde::{Deserialize, Serialize};

/// What differs from plain Arch wherever a `pacman` program is found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Distro {
    #[default]
    Arch,
    /// Its own updater replaces `pacman -Syu`.
    Garuda,
    Omarchy,
    /// Manjaro and Artix: pacman, but not Arch's repositories.
    OwnRepos,
    /// SteamOS and blendOS: the system comes as one image, and pacman's changes are lost with the next.
    Image,
}

impl Distro {
    /// `has`: whether a program is on PATH. A missing updater makes the step fail; pacman alone is
    /// not an answer there.
    pub fn of(os_release: &str, has: impl Fn(&str) -> bool) -> Self {
        let id = os_release
            .lines()
            .find_map(|l| l.trim().strip_prefix("ID="))
            .unwrap_or_default()
            .trim_matches(['"', '\'']);
        match id {
            "steamos" | "blendos" => Self::Image,
            "garuda" => Self::Garuda,
            "manjaro" | "manjaro-arm" | "artix" => Self::OwnRepos,
            "omarchy" => Self::Omarchy,
            // It may still call itself Arch.
            "arch" if has("omarchy") => Self::Omarchy,
            _ => Self::Arch,
        }
    }

    /// The distro's own updater. It asks for root itself.
    pub fn updater(self) -> Option<Vec<String>> {
        let words: &[&str] = match self {
            Self::Garuda => &["garuda-update"],
            Self::Omarchy => &["omarchy", "update"],
            _ => return None,
        };
        Some(words.iter().map(|w| w.to_string()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> Distro {
        Distro::of(text, |_| false)
    }

    #[test]
    fn os_release_names_the_distro() {
        assert_eq!(of("NAME=\"Arch Linux\"\nID=arch\n"), Distro::Arch);
        assert_eq!(of("ID=garuda\nID_LIKE=arch\n"), Distro::Garuda);
        assert_eq!(of("ID=\"manjaro\"\nID_LIKE=arch"), Distro::OwnRepos);
        assert_eq!(of("ID=artix"), Distro::OwnRepos);
        assert_eq!(of("VERSION_ID=3.7\nID=steamos"), Distro::Image);
        assert_eq!(of("ID=endeavouros\nID_LIKE=arch"), Distro::Arch);
        assert_eq!(of(""), Distro::Arch);
    }

    #[test]
    fn omarchy_is_known_by_its_name_or_its_program() {
        assert_eq!(of("ID=omarchy"), Distro::Omarchy);
        assert_eq!(Distro::of("ID=arch", |b| b == "omarchy"), Distro::Omarchy);
    }

    #[test]
    fn only_garuda_and_omarchy_bring_an_updater() {
        for distro in [Distro::Arch, Distro::OwnRepos, Distro::Image] {
            assert_eq!(distro.updater(), None);
        }
        assert_eq!(Distro::Omarchy.updater().unwrap(), ["omarchy", "update"]);
    }
}
