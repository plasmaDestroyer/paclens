//! Do uv or pipx take packages from somewhere else than PyPI? A search there
//! would then describe another package than the one they install.

use std::path::PathBuf;

use crate::model::SourceKind;

const KEYS: [&str; 6] = [
    "index",
    "default-index",
    "index-url",
    "extra-index-url",
    "find-links",
    "no-index",
];

pub fn is_own(kind: &SourceKind) -> bool {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    configured(kind, env, |path| std::fs::read_to_string(path).ok())
}

fn configured(
    kind: &SourceKind,
    env: impl Fn(&str) -> Option<String>,
    read: impl Fn(PathBuf) -> Option<String>,
) -> bool {
    let home = PathBuf::from(env("HOME").unwrap_or_default());
    let config = env("XDG_CONFIG_HOME").map_or(home.join(".config"), PathBuf::from);
    let shared = env("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
    let everywhere = |file: &str| -> Vec<PathBuf> {
        let dirs = shared.split(':').filter(|d| !d.is_empty());
        let dirs = dirs.chain(["/etc/xdg", "/etc"]).map(PathBuf::from);
        dirs.chain([config.clone()]).map(|d| d.join(file)).collect()
    };
    let set = |prefix: &str| {
        KEYS.iter().any(|key| {
            env(&format!(
                "{prefix}_{}",
                key.replace('-', "_").to_uppercase()
            ))
            .is_some()
        })
    };
    let any = |files: Vec<PathBuf>, own: fn(&str) -> bool| {
        files.into_iter().filter_map(&read).any(|text| own(&text))
    };

    let mut files = everywhere("uv/uv.toml");
    files.extend(env("UV_CONFIG_FILE").map(PathBuf::from));
    let uv = set("UV") || any(files, in_toml);
    if *kind == SourceKind::Uv {
        return uv;
    }
    // pipx runs pip, or uv.
    let mut files = everywhere("pip/pip.conf");
    files.extend([home.join(".pip/pip.conf"), "/etc/pip.conf".into()]);
    files.extend(env("PIP_CONFIG_FILE").map(PathBuf::from));
    uv || set("PIP") || any(files, in_ini)
}

/// A file that cannot be read as TOML may say anything.
fn in_toml(text: &str) -> bool {
    text.parse::<toml::Table>()
        .map_or(true, |t| KEYS.iter().any(|key| t.contains_key(*key)))
}

fn in_ini(text: &str) -> bool {
    text.lines()
        .filter_map(|line| line.split_once(['=', ':']))
        .any(|(key, _)| {
            // pip takes `--Index_URL` for `index-url`.
            let key = key.trim().to_lowercase().replace('_', "-");
            KEYS.contains(&key.strip_prefix("--").unwrap_or(&key))
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn own(kind: SourceKind, vars: &[(&str, &str)], files: &[(&str, &str)]) -> bool {
        let find = |list: &[(&str, &str)], name: &str| {
            let hit = list.iter().find(|(k, _)| *k == name);
            hit.map(|(_, v)| v.to_string())
        };
        let env = |name: &str| match name {
            "HOME" => Some("/h".into()),
            _ => find(vars, name),
        };
        configured(&kind, env, |path| find(files, path.to_str().unwrap()))
    }

    #[test]
    fn only_a_different_index_counts() {
        use SourceKind::{Pipx, Uv};
        assert!(!own(Uv, &[], &[]));
        let uv = "/h/.config/uv/uv.toml";
        assert!(!own(Uv, &[], &[(uv, "native-tls = true")]));
        assert!(own(Uv, &[], &[(uv, "[[index]]\nurl = \"https://a\"")]));
        assert!(own(Uv, &[], &[("/etc/uv/uv.toml", "index-url = \"x\"")]));
        assert!(own(Uv, &[], &[(uv, "not toml")]), "unreadable");
        assert!(own(Uv, &[("UV_EXTRA_INDEX_URL", "https://a")], &[]));
        let moved = [("XDG_CONFIG_HOME", "/c")];
        assert!(own(Uv, &moved, &[("/c/uv/uv.toml", "no-index = true")]));

        let dirs = [("XDG_CONFIG_DIRS", "/a:/b")];
        let there = [("/b/pip/pip.conf", "[global]\nindex-url = https://a")];
        assert!(own(Pipx, &dirs, &there) && !own(Pipx, &[], &there));
        assert!(own(Uv, &dirs, &[("/a/uv/uv.toml", "index-url = \"x\"")]));

        let pip = [("/h/.pip/pip.conf", "[global]\nindex-url = https://a")];
        assert!(own(Pipx, &[], &pip) && !own(Uv, &[], &pip));
        for key in ["index_url", "Index-URL", "--index-url"] {
            assert!(in_ini(&format!("[global]\n{key} = https://a")), "{key}");
        }
        assert!(!own(
            Pipx,
            &[],
            &[("/etc/pip.conf", "[global]\ntimeout = 9")]
        ));
        assert!(
            own(Pipx, &[("UV_INDEX", "https://a")], &[]),
            "it may run uv"
        );
    }
}
