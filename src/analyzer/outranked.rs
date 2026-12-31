//! Packages newer than anything the repos offer: `-Syu` skips them every time.

use std::cmp::Ordering;

use crate::model::{Package, ScanResult};

/// pacman refuses the whole transaction over one such package, so every update fails.
pub fn arch_mismatch(scan: &ScanResult) -> Vec<(String, String)> {
    let accepted = &scan.repo_arch.accepted;
    if accepted.is_empty() {
        return Vec::new(); // unknown is not a mismatch
    }
    scan.repo_arch
        .served
        .iter()
        .filter(|(_, arch)| !accepted.iter().any(|a| a == arch))
        .cloned()
        .collect()
}

pub fn arch_summary(scan: &ScanResult) -> Option<String> {
    let bad = arch_mismatch(scan);
    if bad.is_empty() {
        return None;
    }
    let repos: Vec<String> = bad
        .iter()
        .map(|(r, a)| format!("[{r}] serves {a}"))
        .collect();
    Some(format!(
        "updates will fail: {}; pacman.conf accepts {}",
        repos.join(", "),
        scan.repo_arch.accepted.join(" ")
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Outranked {
    pub name: String,
    pub installed: String,
    pub offered: String,
    pub repo: String,
    pub packager: Option<String>,
}

pub fn outranked(scan: &ScanResult) -> Vec<Outranked> {
    let mut out: Vec<Outranked> = scan.packages.iter().filter_map(stranded).collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn stranded(pkg: &Package) -> Option<Outranked> {
    let (repo, offered) = pkg.repo_version.as_ref()?;
    (crate::analyzer::version::compare(&pkg.version, offered) == Ordering::Greater).then(|| {
        Outranked {
            name: pkg.name.clone(),
            installed: pkg.version.clone(),
            offered: offered.clone(),
            repo: repo.clone(),
            packager: pkg.packager.clone(),
        }
    })
}

pub fn summary(stranded: &[Outranked]) -> Option<String> {
    if stranded.is_empty() {
        return None;
    }
    let mut by_packager: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for pkg in stranded {
        *by_packager
            .entry(pkg.packager.as_deref().unwrap_or("an unknown packager"))
            .or_default() += 1;
    }
    let mut groups: Vec<(&str, usize)> = by_packager.into_iter().collect();
    // Then by name, so the sentence is stable between scans.
    groups.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let who = groups
        .iter()
        .take(2)
        .map(|(packager, count)| format!("{count} by {packager}"))
        .collect::<Vec<_>>()
        .join(", ");
    let rest = groups.len().saturating_sub(2);
    let tail = if rest > 0 {
        format!(", and {rest} more")
    } else {
        String::new()
    };
    Some(format!(
        "{} no configured repo can reach: {who}{tail}",
        crate::format::count(stranded.len(), "package"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repo_serving_an_unaccepted_arch_is_reported_and_unknown_is_not() {
        let mut scan = scan_with(Vec::new());
        scan.repo_arch.served = vec![
            ("core".to_string(), "x86_64".to_string()),
            ("cachyos-v3".to_string(), "x86_64_v3".to_string()),
        ];
        assert!(arch_mismatch(&scan).is_empty());
        scan.repo_arch.accepted = vec!["x86_64".to_string()];
        assert_eq!(
            arch_mismatch(&scan),
            vec![("cachyos-v3".to_string(), "x86_64_v3".to_string())]
        );
        let line = arch_summary(&scan).expect("finding");
        assert!(line.contains("[cachyos-v3] serves x86_64_v3"), "{line}");
        scan.repo_arch.accepted.push("x86_64_v3".to_string());
        assert!(arch_summary(&scan).is_none());
    }
    use crate::model::{InstallReason, SourceId};

    fn pkg(name: &str, installed: &str, offer: Option<(&str, &str)>) -> Package {
        Package {
            name: name.to_string(),
            version: installed.to_string(),
            source_id: SourceId::pacman(),
            install_reason: InstallReason::Explicit,
            size_bytes: None,
            description: None,
            depends_on: Vec::new(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: Vec::new(),
            runtime: false,
            scope: None,
            foreign: false,
            signed: true,
            packager: Some("CachyOS <x@y>".to_string()),
            installation: None,
            flatpak_ref: None,
            repo_version: offer.map(|(r, v)| (r.to_string(), v.to_string())),
        }
    }

    fn scan_with(packages: Vec<Package>) -> ScanResult {
        let mut scan = ScanResult::empty();
        scan.packages = packages;
        scan
    }

    #[test]
    fn a_package_newer_than_every_repo_is_stranded() {
        let scan = scan_with(vec![pkg("php", "8.5.10-2", Some(("extra", "8.5.10-1")))]);
        let found = outranked(&scan);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "php");
        assert_eq!(found[0].installed, "8.5.10-2");
        assert_eq!(found[0].offered, "8.5.10-1");
        assert_eq!(found[0].repo, "extra");
    }

    #[test]
    fn an_ordinary_pending_update_is_not_stranded() {
        let scan = scan_with(vec![pkg("bash", "5.3.15-1", Some(("core", "5.3.15-2")))]);
        assert!(outranked(&scan).is_empty());
    }

    #[test]
    fn an_epoch_is_respected_rather_than_the_version_string() {
        // The installed one wins on epoch despite the lower version.
        let scan = scan_with(vec![pkg(
            "linux-api-headers",
            "1:7.1-1",
            Some(("core", "7.2-1")),
        )]);
        assert_eq!(outranked(&scan).len(), 1);
    }

    #[test]
    fn a_package_no_repo_offers_at_all_is_not_this_finding() {
        let scan = scan_with(vec![pkg("timr-bin", "1.0-1", None)]);
        assert!(outranked(&scan).is_empty());
    }

    #[test]
    fn the_summary_groups_by_who_built_them() {
        let mut arch = pkg("go", "2:1.27.1-2", Some(("extra", "2:1.27.1-1")));
        arch.packager = Some("Arch <a@b>".to_string());
        let scan = scan_with(vec![
            pkg("php", "8.5.10-2", Some(("extra", "8.5.10-1"))),
            pkg("sddm", "0.21.0-8", Some(("extra", "0.21.0-7"))),
            arch,
        ]);
        let line = summary(&outranked(&scan)).expect("a finding");
        assert!(
            line.starts_with("3 packages no configured repo can reach"),
            "{line}"
        );
        assert!(line.contains("2 by CachyOS"), "{line}");
        assert!(line.contains("1 by Arch"), "{line}");
    }

    #[test]
    fn nothing_stranded_says_nothing() {
        assert_eq!(summary(&[]), None);
        let scan = scan_with(vec![pkg("bash", "5.3.15-2", None)]);
        assert_eq!(summary(&outranked(&scan)), None);
    }
}
