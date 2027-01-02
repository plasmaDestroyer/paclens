//! Extensions of the GitHub CLI.

use super::{CommandRunner, ProviderError, checked, with_updates};
use crate::model::{Package, PendingUpdate, SourceId};

pub fn update_command() -> Vec<String> {
    ["gh", "extension", "upgrade", "--all"]
        .map(String::from)
        .into()
}

fn id() -> SourceId {
    SourceId("gh".into())
}

pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let out = checked(runner, "gh", &["extension", "list"], 0)?;
    let packages: Vec<Package> = out.stdout.lines().filter_map(parse_row).collect();
    if packages.is_empty() {
        return Ok(Default::default());
    }
    // The dry run calls an extension up to date when GitHub does not answer.
    let left = ["api", "rate_limit", "--jq", ".resources.core.remaining"];
    let reached = checked(runner, "gh", &left, 0).and_then(|o| match o.stdout.trim().parse() {
        Ok(1u32..) => Ok(()),
        _ => Err(ProviderError::Incomplete {
            packages: Vec::new(),
            reason: "GitHub did not answer, or its request limit is used up".into(),
        }),
    });
    if let Err(err) = reached {
        return with_updates(packages, Err(err));
    }
    let args = ["extension", "upgrade", "--all", "--dry-run"];
    let updates = checked(runner, "gh", &args, 0).map(|o| parse_updates(&o.stdout));
    with_updates(packages, updates)
}

/// `gh dash`, its repository, its version.
fn parse_row(line: &str) -> Option<Package> {
    let mut cols = line.split('\t');
    let name = cols.next()?.strip_prefix("gh ")?;
    let repository = cols.next()?.to_string();
    let version = cols.next()?.to_string();
    Some(Package {
        description: Some(repository),
        ..Package::listed(id(), format!("gh-{name}"), version)
    })
}

/// `[  dash]: would have upgraded from v4.5.0 to v4.28.1`
fn parse_updates(stdout: &str) -> Vec<PendingUpdate> {
    let rows = stdout.lines().filter_map(|line| {
        let (name, rest) = line.strip_prefix('[')?.split_once("]: ")?;
        let (from, to) = rest
            .strip_prefix("would have upgraded from ")?
            .split_once(" to ")?;
        Some(PendingUpdate {
            package_name: format!("gh-{}", name.trim()),
            current_version: from.to_string(),
            available_version: to.trim().to_string(),
            source_id: id(),
            size: Default::default(),
        })
    });
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    const LEFT: &str = "gh api rate_limit --jq .resources.core.remaining";

    #[test]
    fn no_answer_from_github_is_not_up_to_date() {
        let list = include_str!("../../tests/fixtures/gh/list.txt");
        for (out, code) in [("0\n", 0), ("", 1), ("", 0)] {
            let runner = MockRunner::new()
                .with("gh extension list", list, 0)
                .with(LEFT, out, code);
            let Err(ProviderError::Incomplete { packages, .. }) = scan(&runner) else {
                panic!("GitHub was not reached");
            };
            assert_eq!(packages.len(), 2);
        }
    }

    #[test]
    fn a_dry_run_names_both_versions() {
        let list = include_str!("../../tests/fixtures/gh/list.txt");
        let dry = include_str!("../../tests/fixtures/gh/dry_run.txt");
        let runner = MockRunner::new()
            .with("gh extension list", list, 0)
            .with(LEFT, "4990\n", 0)
            .with("gh extension upgrade --all --dry-run", dry, 0);
        let (packages, updates) = scan(&runner).unwrap();
        let rows: Vec<_> = packages.iter().map(|p| (&*p.name, &*p.version)).collect();
        assert_eq!(rows, [("gh-branch", "b2e79733"), ("gh-dash", "v4.5.0")]);
        assert_eq!(updates[1].package_name, "gh-dash");
        assert_eq!(updates[1].available_version, "v4.28.1");
    }

    #[test]
    fn without_extensions_github_is_not_asked() {
        let runner = MockRunner::new().with("gh extension list", "", 0);
        assert_eq!(scan(&runner).unwrap(), Default::default());
    }

    #[test]
    fn an_extension_that_is_current_is_no_update() {
        assert!(parse_updates("[dash]: already up to date\n").is_empty());
    }
}
