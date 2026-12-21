//! Cached filenames are evidence of possible versions, never of compatibility.
use super::{WhyReport, history, version};
use crate::model::ScanResult;

fn candidate<'a>(file: &'a str, name: &str) -> Option<&'a str> {
    if !file.starts_with(name) {
        return None;
    }
    let (stem, ext) = file.rsplit_once(".pkg.tar")?;
    if !matches!(
        ext,
        "" | ".gz" | ".xz" | ".zst" | ".bz2" | ".lz4" | ".lrz" | ".lzo" | ".Z"
    ) || !stem
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"@._+:-".contains(&b))
    {
        return None;
    }
    let (prefix, arch) = stem.rsplit_once('-')?;
    if arch != "any" && arch != std::env::consts::ARCH {
        return None;
    }
    let version = prefix.strip_prefix(name)?.strip_prefix('-')?;
    let (pkgver, rel) = version.split_once('-')?;
    (!pkgver.is_empty() && !rel.is_empty() && !rel.contains('-')).then_some(version)
}

/// Copyable advice only. Never part of an ActionPlan.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Downgrade {
    pub version: String,
    pub path: String,
    pub previous: bool,
    pub signature_present: bool,
    pub command: String,
}

impl Downgrade {
    pub fn evidence(&self) -> String {
        let history = if self.previous {
            "previous (pacman log)"
        } else {
            "previous version unconfirmed by log"
        };
        let signature = if self.signature_present {
            ".sig present, unverified"
        } else {
            "no matching .sig"
        };
        format!("{} - {history} - {signature}", self.version)
    }
}

fn command(tool: Option<&str>, path: &str) -> String {
    let argv: Vec<_> = tool
        .into_iter()
        .chain(["pacman", "-U", path])
        .map(str::to_owned)
        .collect();
    crate::format::display_command(&argv)
}

pub fn annotate(
    report: &mut WhyReport,
    scan: &ScanResult,
    log: &[history::Transaction],
    tool: Option<&str>,
) {
    let WhyReport::Found(d) = report else { return };
    if !d.caps.dependency_graph {
        return;
    }
    let Some(files) = &scan.cached_archives else {
        return;
    };
    let Some(pkg) = scan
        .packages
        .iter()
        .find(|p| p.name == d.package && p.source_id == d.source_id)
    else {
        return;
    };
    let mut archives: Vec<_> = files
        .iter()
        .filter_map(|file| Some((candidate(file, &pkg.name)?, file)))
        .filter(|(v, _)| version::compare(v, &pkg.version).is_lt())
        .collect();
    if archives.is_empty() {
        return;
    }
    archives.sort_by(|a, b| version::compare(b.0, a.0));
    let previous = history::package_history(log, &pkg.name)
        .into_iter()
        .find(|e| e.from != e.to)
        .filter(|e| e.to.as_ref() == Some(&pkg.version))
        .and_then(|e| e.from.as_deref());
    d.downgrades = archives
        .into_iter()
        .map(|(version, file)| {
            let path = format!("{}{file}", crate::model::PACMAN_CACHE_DIR);
            Downgrade {
                version: version.into(),
                previous: Some(version) == previous,
                signature_present: files.contains(&format!("{file}.sig")),
                command: command(tool, &path),
                path,
            }
        })
        .collect();
    d.caveats.push(
        "Default cache only. Versions inferred from filenames. Verify archives before use.".into(),
    );
    d.caveats.push("Downgrades can break dependents. On a dependency conflict pacman may ask or refuse. The next -Syu normally upgrades again unless IgnorePkg blocks it. Holding packages can break compatibility.".into());
    if tool.is_none() {
        d.caveats
            .push("No privilege tool found. Commands require root.".into());
    }
    if !d.required_by.is_empty() {
        d.caveats
            .push(format!("Dependents at risk: {}", d.required_by.join(", ")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn downgrade_advice_quotes_paths_and_uses_detected_tool() {
        assert_eq!(
            command(Some("pkexec"), "/cache dir/a.pkg.tar.zst"),
            "pkexec pacman -U '/cache dir/a.pkg.tar.zst'"
        );
        assert_eq!(command(None, "/cache/a"), "pacman -U /cache/a");
    }

    #[test]
    fn archives_require_exact_name_arch_and_complete_suffix() {
        assert_eq!(
            candidate(
                include_str!("../../tests/fixtures/cache/archives.txt").trim(),
                "adwaita-fonts"
            ),
            Some("51.0-2")
        );
        for f in [
            "adwaita-fonts-extra-1-1-any.pkg.tar.zst",
            "adwaita-fonts-1-1-any.pkg.tar.zst.sig",
            "adwaita-fonts-1-1-any.pkg.tar.part",
            "adwaita-fonts-1-1-wrong.pkg.tar.xz",
        ] {
            assert_eq!(candidate(f, "adwaita-fonts"), None);
        }
    }
}
