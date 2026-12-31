//! `pacman -Qm` also lists packages of a removed repo, so foreign does not mean AUR.

use crate::model::Package;

/// makepkg signs nothing and names no packager by default. A user who changed both
/// in makepkg.conf reads as "from a repo".
pub fn built_here(pkg: &Package) -> bool {
    !pkg.signed || pkg.packager.is_none()
}

pub fn unowned(packages: &[Package]) -> Vec<&Package> {
    let mut out: Vec<&Package> = packages
        .iter()
        .filter(|p| p.foreign && !built_here(p))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn by_packager(packages: &[&Package]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for p in packages {
        let who = p.packager.clone().unwrap_or_else(|| "unknown".to_string());
        match out.iter_mut().find(|(name, _)| name == &who) {
            Some((_, n)) => *n += 1,
            None => out.push((who, 1)),
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{InstallReason, SourceId};

    fn pkg(name: &str, foreign: bool, signed: bool, packager: Option<&str>) -> Package {
        Package {
            installation: None,
            flatpak_ref: None,
            repo_version: None,
            scope: None,
            name: name.to_string(),
            version: "1".to_string(),
            source_id: SourceId::pacman(),
            install_reason: InstallReason::Explicit,
            size_bytes: None,
            description: None,
            depends_on: Vec::new(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: Vec::new(),
            runtime: false,
            foreign,
            signed,
            packager: packager.map(str::to_string),
        }
    }

    #[test]
    fn a_locally_built_package_is_the_aur_one() {
        assert!(built_here(&pkg("antigravity", true, false, None)));
        assert!(!built_here(&pkg(
            "cachyos-hello",
            true,
            true,
            Some("CachyOS <admin@cachyos.org>")
        )));
        assert!(built_here(&pkg("signed-anon", true, true, None)));
        assert!(built_here(&pkg("named-unsigned", true, false, Some("me"))));
    }

    #[test]
    fn unowned_is_foreign_and_not_built_here() {
        let packages = vec![
            pkg("in-a-repo", false, true, Some("Arch")),
            pkg("from-the-aur", true, false, None),
            pkg("cachyos-hello", true, true, Some("CachyOS")),
            pkg("asusctl", true, true, Some("CachyOS")),
        ];
        let found = unowned(&packages);
        let names: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["asusctl", "cachyos-hello"]);
        assert_eq!(by_packager(&found), vec![("CachyOS".to_string(), 2)]);
    }

    #[test]
    fn a_machine_with_all_its_repos_finds_nothing() {
        let packages = vec![
            pkg("firefox", false, true, Some("Arch")),
            pkg("brave-bin", true, false, None),
        ];
        assert!(unowned(&packages).is_empty());
    }
}
