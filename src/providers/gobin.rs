//! Binaries installed with `go install` (#16). Go records the module and
//! version inside each binary (`go version -m`), so the inventory needs no
//! state file. Everything lives under `$GOPATH/bin` or `$GOBIN`: never
//! privileged.
//!
//! Only a binary built from a published module carries that module's
//! checksum. One built from a local checkout has `(devel)`, or since Go 1.24
//! a made-up version, and no checksum. It has nothing to compare against, is
//! marked `foreign`, and the update step leaves it alone rather than
//! replacing it with whatever `@latest` resolves to.

use crate::model::{InstallReason, Package, PendingUpdate, SourceId};
use crate::providers::{CommandRunner, ProviderError};

pub const GO_BIN: &str = "go";

/// One binary as `go version -m` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoBinary {
    pub bin: String,
    pub path: String,
    pub module: String,
    /// `None` for a local build.
    pub version: Option<String>,
}

/// Parse `go version -m <dir>`: a `<file>: goX` header per binary, then
/// tab-indented `path` and `mod` lines among the deps.
pub fn parse_version_m(stdout: &str) -> Vec<GoBinary> {
    let mut out: Vec<GoBinary> = Vec::new();
    for line in stdout.lines() {
        if !line.starts_with(char::is_whitespace) {
            let Some((file, _)) = line.rsplit_once(": ") else {
                continue;
            };
            let bin = file.rsplit('/').next().unwrap_or(file).to_string();
            out.push(GoBinary {
                bin,
                path: String::new(),
                module: String::new(),
                version: None,
            });
            continue;
        }
        let Some(cur) = out.last_mut() else { continue };
        let cols: Vec<&str> = line.split_whitespace().collect();
        match cols.as_slice() {
            ["path", p, ..] => cur.path = p.to_string(),
            ["mod", m, v, sum @ ..] => {
                cur.module = m.to_string();
                cur.version = (!sum.is_empty()).then(|| v.to_string());
            }
            _ => {}
        }
    }
    out.retain(|b| !b.path.is_empty());
    out
}

fn run(runner: &dyn CommandRunner, args: &[&str]) -> Result<String, ProviderError> {
    let out = runner
        .run(GO_BIN, args)
        .map_err(|source| ProviderError::Exec {
            program: GO_BIN.to_string(),
            source,
        })?;
    if out.exit_code != 0 {
        return Err(ProviderError::CommandFailed {
            program: format!("go {}", args.join(" ")),
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    Ok(out.stdout)
}

/// Where `go install` puts binaries: `$GOBIN`, else `$GOPATH/bin`.
fn bin_dir(runner: &dyn CommandRunner) -> Result<String, ProviderError> {
    let env = run(runner, &["env", "GOBIN", "GOPATH"])?;
    let mut lines = env.lines().map(str::trim);
    let gobin = lines.next().unwrap_or_default();
    let gopath = lines.next().unwrap_or_default();
    Ok(if gobin.is_empty() {
        format!("{gopath}/bin")
    } else {
        gobin.to_string()
    })
}

/// Has `go install` put anything here? Having go is not having such binaries.
pub fn present(runner: &dyn CommandRunner) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let runs = |e: std::io::Result<std::fs::DirEntry>| {
        e.and_then(|e| std::fs::metadata(e.path()))
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    bin_dir(runner)
        .map(|dir| std::fs::read_dir(dir).is_ok_and(|mut d| d.any(runs)))
        .unwrap_or(true)
}

pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let dir = bin_dir(runner)?;
    if !std::path::Path::new(&dir).is_dir() {
        return Ok(Default::default()); // nothing installed is an empty source
    }
    let binaries = parse_version_m(&run(runner, &["version", "-m", &dir])?);
    let mut packages = Vec::new();
    for b in &binaries {
        packages.push(Package {
            name: b.bin.clone(),
            version: b.version.clone().unwrap_or_else(|| "(devel)".to_string()),
            source_id: SourceId::gobin(),
            install_reason: InstallReason::Explicit,
            size_bytes: None,
            description: Some(b.path.clone()),
            depends_on: Vec::new(),
            required_by: Vec::new(),
            optional_deps: Vec::new(),
            provides: vec![b.bin.clone()],
            runtime: false,
            scope: None,
            foreign: b.version.is_none(),
            signed: false,
            packager: None,
            installation: None,
            flatpak_ref: None,
            repo_version: None,
        });
    }
    super::with_updates(packages, latest_versions(runner, &binaries))
}

fn latest_versions(
    runner: &dyn CommandRunner,
    binaries: &[GoBinary],
) -> Result<Vec<PendingUpdate>, ProviderError> {
    let mut updates = Vec::new();
    for b in binaries {
        if let Some(current) = &b.version {
            let target = format!("{}@latest", b.module);
            {
                let latest = run(runner, &["list", "-m", "-f", "{{.Version}}", &target])?;
                let latest = latest.trim();
                if !latest.is_empty() && latest != current {
                    updates.push(PendingUpdate {
                        package_name: b.bin.clone(),
                        current_version: current.clone(),
                        available_version: latest.to_string(),
                        source_id: SourceId::gobin(),
                        size: Default::default(),
                    });
                }
            }
        }
    }
    Ok(updates)
}

/// Reinstall every binary that came from a published module at `@latest`.
/// One fixed command, because `update` runs without a scan; a build without
/// a checksum (`$4`) is skipped so a local checkout is never overwritten.
pub fn update_command() -> Vec<String> {
    let script = r#"d=$(go env GOBIN) && d=${d:-$(go env GOPATH)/bin} || exit 1; [ -d "$d" ] || exit 0; l=$(go version -m "$d") || exit 1; printf '%s\n' "$l" | awk '$1=="path"{p=$2} $1=="mod"&&$4{print p"@latest"}' | xargs -rn1 go install"#;
    vec!["sh".to_string(), "-c".to_string(), script.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERSION_M: &str = "/home/u/go/bin/pomo: go1.26.3\n\tpath\tgithub.com/Bahaaio/pomo\n\tmod\tgithub.com/Bahaaio/pomo\tv1.2.1\th1:x=\n\tdep\tgithub.com/a/b\tv0.1.0\th1:y=\n/home/u/go/bin/hellogo: go1.26.3\n\tpath\tgithub.com/me/hellogo\n\tmod\tgithub.com/me/hellogo\t(devel)\t\n";

    #[test]
    fn version_m_gives_each_binary_its_module_and_version() {
        let b = parse_version_m(VERSION_M);
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].bin, "pomo");
        assert_eq!(b[0].module, "github.com/Bahaaio/pomo");
        assert_eq!(b[0].version.as_deref(), Some("v1.2.1"));
        assert_eq!(b[1].version, None, "(devel) has no version");
    }

    #[test]
    fn only_a_program_counts_as_something_go_installed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("paclens-gohas-{}", std::process::id()));
        let d = dir.to_string_lossy().to_string();
        let runner = crate::providers::test_support::MockRunner::new().with(
            "go env GOBIN GOPATH",
            &format!("{d}\n/unused\n"),
            0,
        );
        assert!(!present(&runner), "no directory");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("README"), "").unwrap();
        assert!(!present(&runner), "a note and a folder");
        std::fs::write(dir.join("tool"), "").unwrap();
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(dir.join("tool"), mode).unwrap();
        assert!(present(&runner));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_devel_build_is_never_checked_or_offered() {
        let dir = std::env::temp_dir().join(format!("paclens-gobin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().to_string();
        let runner = crate::providers::test_support::MockRunner::new()
            .with("go env GOBIN GOPATH", &format!("{d}\n/unused\n"), 0)
            .with(&format!("go version -m {d}"), VERSION_M, 0)
            .with(
                "go list -m -f {{.Version}} github.com/Bahaaio/pomo@latest",
                "v1.3.0\n",
                0,
            );
        let (p, u) = scan(&runner).expect("scans");
        assert_eq!(p.len(), 2);
        assert!(p[1].foreign, "hellogo is a local build");
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].available_version, "v1.3.0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_local_build_with_a_made_up_version_is_still_local() {
        let b = parse_version_m(
            "/b/tool: go1.26.3\n\tpath\tx.com/tool\n\tmod\tx.com/tool\tv0.0.0-20261224154517-32028c3ce96e\t\n",
        );
        assert_eq!(b[0].version, None);
    }

    /// The real script against a stand-in `go`.
    #[test]
    fn the_update_installs_published_builds_and_reports_a_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("paclens-gorun-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let own = dir.join("a b/bin");
        std::fs::create_dir_all(&own).unwrap();
        let list = VERSION_M.replace("(devel)", "v0.0.0-2026-abc");
        std::fs::write(dir.join("list"), list).unwrap();
        let go = dir.join("go");
        std::fs::write(
            &go,
            "#!/bin/sh\ncd \"${0%/*}\"\ncase \"$1 $2\" in\n'env GOBIN') ;;\n'env GOPATH') echo \"$PWD/a b\";;\n\
             'version -m') echo \"$3\" >dir; cat list;;\n*) echo \"$*\" >>ran; exit 1;;\nesac\n",
        )
        .unwrap();
        std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd = update_command();
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
        let status = std::process::Command::new(&cmd[0])
            .args(&cmd[1..])
            .env("PATH", &path)
            .status()
            .unwrap();
        let read = |f| std::fs::read_to_string(dir.join(f)).unwrap();
        assert_eq!(read("dir"), format!("{}\n", own.display()));
        assert_eq!(read("ran"), "install github.com/Bahaaio/pomo@latest\n");
        assert!(
            !status.success(),
            "a failed install must not look like one that worked"
        );
        // Not being able to read the builds is no "nothing to do".
        std::fs::write(
            &go,
            "#!/bin/sh\n[ \"$1\" = version ] && exit 1\necho \"${0%/*}\"\n",
        )
        .unwrap();
        let status = std::process::Command::new(&cmd[0])
            .args(&cmd[1..])
            .env("PATH", &path)
            .status()
            .unwrap();
        assert!(!status.success());
        // go without a single `go install` is no failure either.
        std::fs::write(
            &go,
            "#!/bin/sh\n[ \"$1\" = version ] && exit 1\necho /nowhere\n",
        )
        .unwrap();
        let mut run = std::process::Command::new(&cmd[0]);
        let status = run.args(&cmd[1..]).env("PATH", &path).status();
        assert!(status.unwrap().success());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeout_and_failed_partial_output_are_unknown() {
        for code in [i32::MIN, 3] {
            let runner = crate::providers::test_support::MockRunner::new()
                .with("go env GOBIN GOPATH", "/tmp\n", 0)
                .with("go version -m /tmp", VERSION_M, 0)
                .with(
                    "go list -m -f {{.Version}} github.com/Bahaaio/pomo@latest",
                    "v1.3.0",
                    code,
                );
            assert!(
                matches!(scan(&runner),Err(ProviderError::Incomplete{packages,..}) if !packages.is_empty())
            );
        }
    }
}
