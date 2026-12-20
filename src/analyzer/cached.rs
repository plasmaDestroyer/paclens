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

pub fn annotate(report: &mut WhyReport, scan: &ScanResult, log: &[history::Transaction]) {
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
    let mut versions: Vec<_> = files
        .iter()
        .filter_map(|f| candidate(f, &pkg.name))
        .filter(|v| version::compare(v, &pkg.version).is_lt())
        .collect();
    if versions.is_empty() {
        return;
    }
    versions.sort_by(|a, b| version::compare(b, a));
    versions.dedup();
    let previous = history::package_history(log, &pkg.name)
        .into_iter()
        .find(|e| e.from != e.to)
        .filter(|e| e.to.as_ref() == Some(&pkg.version))
        .and_then(|e| e.from.as_deref());
    let list = versions
        .iter()
        .map(|v| {
            if Some(*v) == previous {
                format!("{v} (previous)")
            } else {
                v.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    d.caveats
        .push(format!("Older in cache [inferred from filenames]: {list}"));
    d.caveats.push("Downgrades can break dependents. Next full upgrade normally restores the newer version unless IgnorePkg blocks it. Holding packages can also break compatibility.".into());
    if !d.required_by.is_empty() {
        d.caveats
            .push(format!("Dependents at risk: {}", d.required_by.join(", ")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
