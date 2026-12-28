use super::*;

/// Commands installed by more than one source, and which copy `PATH` runs
/// (#18). A copy counts only when its source vouches for it — the tool's
/// own inventory, a brew link into its Cellar, a rustup proxy — never for
/// sitting in a directory; one `pacman -Qo` says which `/usr/bin` namesakes
/// pacman owns.
pub(super) fn find_shadows(
    runner: &dyn CommandRunner,
    home: Option<&Path>,
    packages: &[crate::model::Package],
    pacman_present: bool,
    failures: &mut std::collections::HashSet<SourceId>,
) -> Vec<crate::analyzer::shadows::Shadow> {
    use crate::analyzer::shadows::{BinDir, cellar_formula, find, parse_owners};
    use std::os::unix::fs::MetadataExt;
    let exec = executable_in;
    let real = |d: PathBuf| std::fs::canonicalize(&d).unwrap_or(d);
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let under = |p: &str| home.map(|h| h.join(p));
    let names = |d: &Path| -> Vec<String> {
        std::fs::read_dir(d)
            .map(|es| {
                es.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    // What a source's inventory says it put on PATH: `(command, package)`.
    let declared = |source: &str| -> Vec<(String, Option<String>)> {
        packages
            .iter()
            .filter(|p| p.source_id.as_str() == source)
            .flat_map(|p| p.provides.iter().map(|b| (b.clone(), Some(p.name.clone()))))
            .collect()
    };
    let mut dirs: Vec<BinDir> = Vec::new();
    // ponytail: env and default locations only, not `go env` / `brew
    // --prefix`; a relocated install without its variable set is missed.
    if let Some(dir) = env("CARGO_HOME")
        .or_else(|| under(".cargo"))
        .map(|c| c.join("bin"))
    {
        // rustup's proxies are links (or hard links) to rustup itself.
        let id = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        let rustup = id(&dir.join("rustup"));
        let proxies = names(&dir)
            .into_iter()
            .filter(|b| b != "rustup" && rustup.is_some() && id(&dir.join(b)) == rustup)
            .map(|b| (b, None))
            .collect();
        let dir = real(dir);
        dirs.push(BinDir {
            source: "rustup".to_string(),
            dir: dir.clone(),
            bins: proxies,
        });
        dirs.push(BinDir {
            source: "cargo".to_string(),
            dir,
            bins: declared("cargo"),
        });
    }
    if let Some(dir) = env("HOMEBREW_PREFIX")
        .or_else(|| Some(PathBuf::from("/home/linuxbrew/.linuxbrew")))
        .map(|p| p.join("bin"))
    {
        let bins = names(&dir)
            .into_iter()
            .filter_map(|b| {
                let formula = cellar_formula(&std::fs::read_link(dir.join(&b)).ok()?)?;
                Some((b, Some(formula)))
            })
            .collect();
        dirs.push(BinDir {
            source: "brew".to_string(),
            dir: real(dir),
            bins,
        });
    }
    let gobin =
        env("GOBIN").or_else(|| env("GOPATH").or_else(|| under("go")).map(|g| g.join("bin")));
    let uvbin = env("UV_TOOL_BIN_DIR")
        .or_else(|| env("XDG_BIN_HOME"))
        .or_else(|| under(".local/bin"));
    for (source, dir) in [("gobin", gobin), ("uv", uvbin)] {
        if let Some(dir) = dir {
            dirs.push(BinDir {
                source: source.to_string(),
                dir: real(dir),
                bins: declared(source),
            });
        }
    }
    for d in &mut dirs {
        let dir = d.dir.clone();
        d.bins.retain(|(b, _)| exec(&dir, b));
    }
    let usr: Vec<String> = dirs
        .iter()
        .flat_map(|d| d.bins.iter().map(|(b, _)| b.clone()))
        .filter(|b| exec(Path::new("/usr/bin"), b))
        .map(|b| format!("/usr/bin/{b}"))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let owned = if pacman_present && !usr.is_empty() {
        let args: Vec<&str> = std::iter::once("-Qo")
            .chain(usr.iter().map(String::as_str))
            .collect();
        match runner.run(pacman::PACMAN_BIN, &args) {
            Ok(out) => {
                let (owners, complete) =
                    parse_owners(&usr, &out.stdout, &out.stderr, out.exit_code);
                if !complete {
                    failures.insert(SourceId::pacman());
                    tracing::warn!(
                        code = out.exit_code,
                        "incomplete pacman -Qo ownership lookup"
                    );
                }
                owners
            }
            Err(err) => {
                failures.insert(SourceId::pacman());
                tracing::warn!(error=%err,"pacman -Qo ownership lookup failed");
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    find(&dirs, &owned, &reader_path(), exec)
}

pub(super) fn executable_in(dir: &Path, bin: &str) -> bool {
    !bin.contains('/') && crate::providers::is_executable(&dir.join(bin))
}

pub(super) fn reader_path() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|path| search_dirs(&path))
        .unwrap_or_default()
}

pub(super) fn search_dirs(path: &std::ffi::OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path)
        .filter_map(|dir| {
            let dir = if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir.as_path()
            };
            std::fs::canonicalize(dir).ok()
        })
        .collect()
}
