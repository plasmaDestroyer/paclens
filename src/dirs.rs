//! The user's home and XDG base directories.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| !home.as_os_str().is_empty())
}

pub fn config() -> Option<PathBuf> {
    base("XDG_CONFIG_HOME", ".config")
}

pub fn data() -> Option<PathBuf> {
    base("XDG_DATA_HOME", ".local/share")
}

pub fn cache() -> Option<PathBuf> {
    base("XDG_CACHE_HOME", ".cache")
}

fn base(var: &str, fallback: &str) -> Option<PathBuf> {
    Some(resolve(std::env::var_os(var), &home()?, fallback))
}

/// The XDG spec says to ignore a relative path, which an empty one also is.
fn resolve(value: Option<OsString>, home: &Path, fallback: &str) -> PathBuf {
    value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(fallback))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(value: Option<&str>) -> PathBuf {
        resolve(value.map(Into::into), Path::new("/home/me"), ".config")
    }

    #[test]
    fn an_absolute_value_wins() {
        assert_eq!(resolved(Some("/etc/me")), Path::new("/etc/me"));
    }

    #[test]
    fn unset_empty_and_relative_values_fall_back_to_home() {
        for value in [None, Some(""), Some("conf"), Some("./conf")] {
            assert_eq!(resolved(value), Path::new("/home/me/.config"));
        }
    }
}
