//! Global npm packages (#13) — the ones you installed, not pacman's.
//!
//! On Arch the global prefix is `/usr`, shared with packages pacman owns
//! (`npm` itself, `node-gyp`, …). Those are pacman's to update and are left
//! out. A global update requires a private prefix and complete ownership evidence.

use crate::model::{InstallReason, Package, PendingUpdate, SourceId};
use crate::providers::{CommandRunner, ProviderError};

pub const NPM_BIN: &str = "npm";

/// `name@version` → `(name, version)`, scoped names (`@scope/name@1.0`) kept.
fn split_spec(spec: &str) -> Option<(&str, &str)> {
    let at = spec.rfind('@').filter(|&i| i > 0)?;
    Some((&spec[..at], &spec[at + 1..]))
}

/// `npm ls -g --depth=0 --parseable --long`: `dir:name@version[:…]` per line
/// (the first line is the prefix itself, with no spec).
pub fn parse_ls(stdout: &str) -> Vec<(String, String, String)> {
    stdout
        .lines()
        .filter_map(|l| {
            let mut cols = l.split(':');
            let dir = cols.next()?;
            let (name, version) = split_spec(cols.next()?)?;
            Some((dir.to_string(), name.to_string(), version.to_string()))
        })
        .collect()
}

/// `npm outdated -g --parseable`: `dir:wanted:current:latest:location`.
pub fn parse_outdated(stdout: &str) -> Vec<(String, String, String)> {
    stdout
        .lines()
        .filter_map(|l| {
            let cols: Vec<&str> = l.split(':').collect();
            let (name, latest) = split_spec(cols.get(3)?)?;
            let (_, current) = split_spec(cols.get(2)?)?;
            Some((name.to_string(), current.to_string(), latest.to_string()))
        })
        .collect()
}

pub fn scan(
    runner: &dyn CommandRunner,
) -> Result<(Vec<Package>, Vec<PendingUpdate>), ProviderError> {
    let out = runner
        .run(NPM_BIN, &["ls", "-g", "--depth=0", "--parseable", "--long"])
        .map_err(|source| ProviderError::Exec {
            program: NPM_BIN.to_string(),
            source,
        })?;
    if out.exit_code != 0 {
        return Err(ProviderError::CommandFailed {
            program: "npm ls -g".to_string(),
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    let listed = parse_ls(&out.stdout);
    // Which of those directories pacman owns: one `pacman -Qo` over all.
    let dirs: Vec<&str> = listed.iter().map(|(d, _, _)| d.as_str()).collect();
    let mut args = vec!["-Qo"];
    args.extend(&dirs);
    let owned: Vec<String> = runner
        .run("pacman", &args)
        .map(|o| {
            o.stdout
                .lines()
                .filter_map(|l| l.split_once(" is owned by ").map(|(p, _)| p.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let mine: Vec<&(String, String, String)> = listed
        .iter()
        .filter(|(d, _, _)| !owned.iter().any(|o| o.trim_end_matches('/') == d))
        .collect();
    let packages: Vec<Package> = mine
        .iter()
        .map(|(_, name, version)| Package {
            name: name.clone(),
            version: version.clone(),
            source_id: SourceId::npm(),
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
            signed: false,
            packager: None,
            installation: None,
            flatpak_ref: None,
            repo_version: None,
        })
        .collect();
    // `npm outdated` exits 1 when anything is outdated: an answer, not a
    // failure.
    let result = super::checked(runner, NPM_BIN, &["outdated", "-g", "--parseable"], 1)?;
    let outdated = parse_outdated(&result.stdout);
    if result.exit_code == 1 && (outdated.is_empty() || !result.stderr.trim().is_empty()) {
        return Err(ProviderError::CommandFailed {
            program: "npm outdated".into(),
            exit_code: 1,
            stderr: result.stderr,
        });
    }
    let updates = outdated
        .into_iter()
        .filter(|(n, _, _)| packages.iter().any(|p| &p.name == n))
        .map(|(name, current, latest)| PendingUpdate {
            package_name: name,
            current_version: current,
            available_version: latest,
            source_id: SourceId::npm(),
            size: Default::default(),
        })
        .collect();
    Ok((packages, updates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    const LS: &str = "/usr/lib\n/usr/lib/node_modules/@openai/codex:@openai/codex@0.149.0:undefined\n/usr/lib/node_modules/neovim:neovim@5.4.0:undefined\n/usr/lib/node_modules/npm:npm@12.2.0:undefined\n";

    #[test]
    fn specs_split_at_the_last_at_and_keep_scopes() {
        assert_eq!(
            split_spec("@openai/codex@0.149.0"),
            Some(("@openai/codex", "0.149.0"))
        );
        assert_eq!(split_spec("neovim@5.4.0"), Some(("neovim", "5.4.0")));
        assert_eq!(split_spec("/usr/lib"), None);
    }

    #[test]
    fn pacmans_modules_are_left_out_and_outdated_ones_reported() {
        let runner = MockRunner::new()
            .with("npm ls -g --depth=0 --parseable --long", LS, 0)
            .with(
                "pacman -Qo /usr/lib/node_modules/@openai/codex /usr/lib/node_modules/neovim /usr/lib/node_modules/npm",
                "/usr/lib/node_modules/npm/ is owned by npm 12.2.0-1\n",
                1,
            )
            .with(
                "npm outdated -g --parseable",
                "/usr/lib/node_modules/neovim:neovim@5.5.0:neovim@5.4.0:neovim@5.5.0:global\n",
                1,
            );
        let (p, u) = scan(&runner).expect("scans");
        let names: Vec<_> = p.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["@openai/codex", "neovim"]);
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].available_version, "5.5.0");
    }
    #[test]
    fn timeout_and_failed_partial_output_are_unknown() {
        for code in [i32::MIN, 3] {
            let runner = crate::providers::test_support::MockRunner::new()
                .with("npm ls -g --depth=0 --parseable --long", LS, 0)
                .with("npm outdated -g --parseable", LS, code);
            assert!(scan(&runner).is_err());
        }
    }
}

/// npm resolves global modules from its own configuration, independently
/// of PATH. Refuse ambiguous paths, links, shared installs and partial -Qo.
pub fn update_prefix(runner: &dyn CommandRunner) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    let query = |op| {
        let out = runner.run("npm", &[op, "-g"]).ok()?;
        let path = out.stdout.trim_end_matches('\n');
        (out.exit_code == 0
            && out.stderr.is_empty()
            && Path::new(path).is_absolute()
            && !path.contains("${")
            && !path.chars().any(char::is_control)
            && !path.contains('\u{fffd}'))
        .then(|| path.to_owned())
    };
    let prefix = query("prefix").ok_or("prefix unknown")?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let check = |path: &Path| -> Result<(), String> {
        let meta = path.symlink_metadata().map_err(|_| "path unavailable")?;
        if uid == 0 || meta.uid() != uid {
            return Err("not user-owned".into());
        }
        if !meta.is_dir()
            || meta.mode() & 0o022 != 0
            || meta.mode() & 0o700 != 0o700
            || path.canonicalize().ok().as_deref() != Some(path)
        {
            return Err("shared or unsafe path".into());
        }
        use std::os::unix::ffi::OsStrExt;
        let name =
            std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| "invalid path")?;
        // SAFETY: name remains a live, NUL-terminated path.
        if unsafe {
            libc::faccessat(
                libc::AT_FDCWD,
                name.as_ptr(),
                libc::R_OK | libc::W_OK | libc::X_OK,
                libc::AT_EACCESS,
            )
        } != 0
        {
            return Err("not writable".into());
        }
        Ok(())
    };
    let base = Path::new(&prefix);
    // Before the second question: npm takes 0.1 s to answer.
    check(base)?;
    let root = query("root").ok_or("module path unknown")?;
    if Path::new(&root) != base.join("lib/node_modules") {
        return Err("module path differs".into());
    }
    check(&base.join("lib"))?;
    check(&base.join("bin"))?;
    check(Path::new(&root))?;
    let mut paths = Vec::new();
    let mut dirs = vec![std::path::PathBuf::from(&root)];
    while let Some(dir) = dirs.pop() {
        for entry in dir.read_dir().map_err(|_| "unreadable modules")? {
            let path = entry.map_err(|_| "unreadable modules")?.path();
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("invalid module")?;
            if name == ".package-lock.json"
                && path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.uid() == uid)
            {
                continue;
            }
            check(&path)?;
            if dir == Path::new(&root) && name.starts_with('@') {
                dirs.push(path);
                continue;
            }
            let manifest = path.join("package.json");
            if !manifest
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.uid() == uid && m.mode() & 0o022 == 0)
            {
                return Err("unsafe module".into());
            }
            for file in [&path, &manifest] {
                paths.push(file.to_str().ok_or("invalid module")?.to_owned());
            }
        }
    }
    if paths.is_empty() {
        return Err("no global modules".into());
    }
    for chunk in paths.chunks(100) {
        let mut args = vec!["-Qo", "--"];
        args.extend(chunk.iter().map(String::as_str));
        let out = runner
            .run("pacman", &args)
            .map_err(|_| "ownership unknown")?;
        let (owners, complete) =
            crate::analyzer::shadows::parse_owners(chunk, &out.stdout, &out.stderr, out.exit_code);
        if !owners.is_empty() || !out.stdout.is_empty() {
            return Err("pacman owns modules".into());
        }
        if !complete {
            return Err("ownership unknown".into());
        }
    }
    Ok(prefix)
}

#[cfg(test)]
mod prefix_tests {
    use super::*;
    use crate::providers::CommandOutput;
    struct Stub(String, bool);
    impl CommandRunner for Stub {
        fn run(&self, cmd: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
            let mut out = CommandOutput {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            };
            match (cmd, args) {
                ("npm", ["prefix", "-g"]) => out.stdout = self.0.clone(),
                ("npm", ["root", "-g"]) => out.stdout = format!("{}/lib/node_modules", self.0),
                ("pacman", ["-Qo", "--", paths @ ..]) if self.1 => {
                    out.stdout = format!("{} is owned by test 1\n", paths[0])
                }
                ("pacman", ["-Qo", "--", paths @ ..]) => {
                    out.exit_code = paths.len() as i32;
                    for p in paths {
                        out.stderr
                            .push_str(&format!("error: No package owns {p}\n"));
                    }
                }
                _ => panic!("{cmd} {args:?}"),
            }
            Ok(out)
        }
    }
    #[test]
    fn npm_rejects_expansion_in_either_global_path() {
        let unsafe_path = "/home/test/${HOME}";
        let own = std::env::temp_dir().join(format!("paclens-npm-{}", std::process::id()));
        std::fs::create_dir_all(&own).unwrap();
        for (prefix, expected) in [
            (unsafe_path, "prefix unknown"),
            (&own.to_string_lossy(), "module path unknown"),
        ] {
            let runner = crate::providers::test_support::MockRunner::new()
                .with("npm prefix -g", prefix, 0)
                .with("npm root -g", unsafe_path, 0);
            assert_eq!(update_prefix(&runner), Err(expected.into()));
        }
        let _ = std::fs::remove_dir(&own);
    }
    #[test]
    fn private_prefix_requires_unowned_modules_and_no_links() -> std::io::Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("paclens-prefix-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        let prefix = dir.to_string_lossy().into_owned();
        let module = dir.join("lib/node_modules/@scope/tool");
        std::fs::create_dir_all(&module)?;
        std::fs::create_dir(dir.join("bin"))?;
        std::fs::write(module.join("package.json"), "{}")?;
        let runner = Stub(prefix.clone(), false);
        if unsafe { libc::geteuid() } != 0 {
            assert_eq!(update_prefix(&runner), Ok(prefix.clone()));
            assert!(update_prefix(&Stub(prefix, true)).is_err());
        }
        symlink(&module, dir.join("lib/node_modules/link"))?;
        assert!(update_prefix(&runner).is_err());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o775))?;
        assert!(update_prefix(&runner).is_err());
        std::fs::remove_dir_all(dir)
    }
}
