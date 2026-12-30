//! `--only` / `--disable`: which sources one run covers (#30). The CLI's
//! version of the dashboard's `space` toggles — it narrows what a command
//! looks at, never what a source's own step does (pacman is still `-Syu`).

use std::collections::BTreeMap;

use super::output::Kind;
use crate::model::{ScanResult, SourceId};

#[derive(Debug, Clone, Default, clap::Args)]
pub struct SourceFilter {
    /// Only these sources, comma-separated (`--source` is the old name).
    #[arg(
        long,
        alias = "source",
        value_name = "IDS",
        value_delimiter = ',',
        conflicts_with = "disable"
    )]
    pub only: Vec<String>,
    /// Every source except these, comma-separated.
    #[arg(long, value_name = "IDS", value_delimiter = ',')]
    pub disable: Vec<String>,
}

/// The packages named in each source.
pub type Picks = BTreeMap<SourceId, Vec<String>>;

/// `paclens update` targets: `flatpak`, or `uv:ruff,black` for packages.
/// Returns the sources named and the packages picked in them.
pub fn parse_targets(targets: &[String]) -> anyhow::Result<(Vec<String>, Picks)> {
    let mut only: Vec<String> = Vec::new();
    let mut picks = Picks::new();
    let mut whole: Vec<&str> = Vec::new();
    for target in targets {
        let (source, names) = match target.split_once(':') {
            Some((source, names)) => (source, Some(names)),
            None => (target.as_str(), None),
        };
        if !only.iter().any(|s| s == source) {
            only.push(source.to_string());
        }
        let Some(names) = names else {
            whole.push(source);
            continue;
        };
        for name in names.split(',') {
            // It becomes an argument of the tool: never an option to it.
            anyhow::ensure!(
                !name.is_empty() && !name.starts_with('-'),
                Kind::Usage.stop(format!("{target:?}: expected SOURCE:PACKAGE,PACKAGE"))
            );
            picks
                .entry(SourceId(source.to_string()))
                .or_default()
                .push(name.to_string());
        }
    }
    // `uv uv:ruff` asks for all of uv.
    picks.retain(|id, _| !whole.contains(&id.as_str()));
    Ok((only, picks))
}

impl SourceFilter {
    /// The flags that say the same again, for a command written elsewhere.
    pub fn to_args(&self) -> Vec<String> {
        let flag = |name: &str, ids: &[String]| match ids {
            [] => Vec::new(),
            ids => vec![name.to_string(), ids.join(",")],
        };
        let mut args = flag("--only", &self.only);
        args.extend(flag("--disable", &self.disable));
        args
    }

    pub fn allows(&self, id: &SourceId) -> bool {
        if self.only.is_empty() {
            !self.disable.iter().any(|d| d == id.as_str())
        } else {
            self.only.iter().any(|o| o == id.as_str())
        }
    }

    /// Every id named must be one the scan has: a typo that filters
    /// nothing would run, or report, more than was asked for.
    pub fn check(&self, known: &[&str]) -> anyhow::Result<()> {
        if let Some(bad) = self
            .only
            .iter()
            .chain(&self.disable)
            .find(|id| !known.contains(&id.as_str()))
        {
            return Err(Kind::Usage.stop(format!(
                "unknown source {bad:?}; known sources: {}",
                known.join(", ")
            )));
        }
        Ok(())
    }

    /// [`check`](Self::check), then drop the sources left out and their
    /// pending updates, so every count after it covers only what was asked.
    pub fn narrow(&self, scan: &mut ScanResult) -> anyhow::Result<()> {
        let known: Vec<&str> = scan.sources.iter().map(|s| s.id.as_str()).collect();
        self.check(&known)?;
        scan.sources.retain(|s| self.allows(&s.id));
        scan.updates.retain(|u| self.allows(&u.source_id));
        // Packages stay: the reboot check reads the installed kernel. But
        // repo architecture, mirror freshness and outranked repos are about
        // pacman's repos: with pacman left out they say nothing about what
        // was asked for.
        if !self.allows(&SourceId::pacman()) {
            scan.pacman_estimate = None;
            scan.repo_arch = Default::default();
            scan.mirror = None;
            for p in &mut scan.packages {
                p.repo_version = None;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn targets_name_sources_and_packages() {
        let (only, picks) = parse_targets(&ids(&["cargo", "uv:ruff,black", "uv:hf"])).unwrap();
        assert_eq!(only, ["cargo", "uv"]);
        assert_eq!(picks[&SourceId::uv()], ["ruff", "black", "hf"]);
        assert_eq!(picks.len(), 1);
        // All of a source, asked for beside one package of it, is all of it.
        for order in [["uv", "uv:ruff"], ["uv:ruff", "uv"]] {
            let (only, picks) = parse_targets(&ids(&order)).unwrap();
            assert_eq!((only.len(), picks.len()), (1, 0));
        }
        for bad in ["uv:", "uv:ruff,", "uv:--all", "cargo:-a"] {
            assert!(parse_targets(&ids(&[bad])).is_err(), "{bad}");
        }
    }

    #[test]
    fn to_args_says_the_same_filter_again() {
        let filter = SourceFilter {
            only: ids(&["uv", "cargo"]),
            disable: Vec::new(),
        };
        assert_eq!(filter.to_args(), ["--only", "uv,cargo"]);
        assert!(SourceFilter::default().to_args().is_empty());
    }

    #[test]
    fn no_flag_allows_everything() {
        let f = SourceFilter::default();
        assert!(f.allows(&SourceId::pacman()));
        assert!(f.allows(&SourceId::flatpak()));
    }

    #[test]
    fn only_allows_just_the_named_sources() {
        let f = SourceFilter {
            only: ids(&["flatpak", "cargo"]),
            ..Default::default()
        };
        assert!(f.allows(&SourceId::flatpak()));
        assert!(f.allows(&SourceId::cargo()));
        assert!(!f.allows(&SourceId::pacman()));
    }

    #[test]
    fn disable_allows_all_but_the_named_sources() {
        let f = SourceFilter {
            disable: ids(&["pacman"]),
            ..Default::default()
        };
        assert!(!f.allows(&SourceId::pacman()));
        assert!(f.allows(&SourceId::flatpak()));
    }

    #[test]
    fn an_unknown_id_in_either_list_is_named() {
        let known = ["pacman", "flatpak"];
        for f in [
            SourceFilter {
                only: ids(&["pacman", "flatpack"]),
                ..Default::default()
            },
            SourceFilter {
                disable: ids(&["flatpack"]),
                ..Default::default()
            },
        ] {
            let err = f.check(&known).unwrap_err().to_string();
            assert!(err.contains("unknown source \"flatpack\""), "{err}");
            assert!(err.contains("known sources: pacman, flatpak"), "{err}");
        }
        assert!(
            SourceFilter {
                only: ids(&["flatpak"]),
                ..Default::default()
            }
            .check(&known)
            .is_ok()
        );
    }
}
