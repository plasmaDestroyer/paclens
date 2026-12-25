//! Configuration loading.
//!
//! Resolves the config path, creates a default file on first run, and parses
//! TOML into [`Config`]. Parsing is split from IO so it can be unit-tested.

pub mod schema;

pub use schema::{ColorTheme, Config, ExtraMapping, Layout, MinConfidence, Motif};

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use directories::ProjectDirs;

/// The bundled default config, written to disk on first run.
const DEFAULT_CONFIG: &str = include_str!("../../config.default.toml");

/// A parsed config plus any unknown keys that were ignored during parsing.
#[derive(Debug)]
pub struct LoadedConfig {
    pub config: Config,
    pub unknown_keys: Vec<String>,
}

/// Errors that can occur while parsing config text.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("not valid TOML")]
    Parse(#[from] toml::de::Error),
}

/// Parse config text into a [`Config`], collecting any unknown (ignored) keys.
///
/// Pure: no IO. Unknown keys are tolerated (forward compatibility); invalid
/// enum values are tolerated at parse time and handled by typed accessors.
pub fn parse_config(text: &str) -> Result<LoadedConfig, ConfigError> {
    let deserializer = toml::Deserializer::parse(text)?;
    let mut unknown_keys = Vec::new();
    let config =
        serde_ignored::deserialize(deserializer, |path| unknown_keys.push(path.to_string()))?;
    Ok(LoadedConfig {
        config,
        unknown_keys,
    })
}

/// Load config from `explicit_path`, or from the default location (creating a
/// default file there on first run if absent).
pub fn load(explicit_path: Option<&Path>) -> anyhow::Result<LoadedConfig> {
    let path = match explicit_path {
        Some(p) => p.to_path_buf(),
        None => {
            let p = default_config_path()?;
            if !p.exists() {
                write_default_config(&p)?;
            }
            p
        }
    };

    let text = fs::read_to_string(&path)
        .with_context(|| format!("failed to read config file: {}", path.display()))?;

    parse_config(&text).with_context(|| format!("in config file: {}", path.display()))
}

/// `~/.config/paclens/config.toml`, resolved via XDG.
pub fn default_config_path() -> anyhow::Result<PathBuf> {
    let dirs = ProjectDirs::from("", "", "paclens")
        .ok_or_else(|| anyhow!("could not determine the config directory for this platform"))?;
    Ok(dirs.config_dir().join("config.toml"))
}

fn write_default_config(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config directory: {}", parent.display()))?;
    }
    fs::write(path, DEFAULT_CONFIG)
        .with_context(|| format!("failed to write default config: {}", path.display()))?;
    Ok(())
}

/// One setting to keep: section, key, value.
pub type Setting = (&'static str, &'static str, toml::Value);

/// Keep `settings` in the config file, leaving every other line as it is.
/// How many changed.
pub fn save(path: &Path, settings: &[Setting]) -> anyhow::Result<usize> {
    if !path.exists() {
        write_default_config(path)?;
    }
    // The file behind a dotfiles symlink, not the link.
    let path = path.canonicalize()?;
    let (text, changed) = with_settings(&fs::read_to_string(&path)?, settings)?;
    if changed > 0 {
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text)?;
        fs::set_permissions(&tmp, fs::metadata(&path)?.permissions())?;
        fs::rename(&tmp, &path)?;
    }
    Ok(changed)
}

/// `text` with the settings that differ rewritten in place. The result has to
/// parse to exactly the old file plus those values, or nothing is written.
fn with_settings(text: &str, settings: &[Setting]) -> anyhow::Result<(String, usize)> {
    let defaults: toml::Table = DEFAULT_CONFIG.parse()?;
    let mut want: toml::Table = text.parse()?;
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let mut changed = 0;
    for (section, key, value) in settings {
        let now = |table: &toml::Table| table.get(*section)?.get(*key).cloned();
        if now(&want).or_else(|| now(&defaults)).as_ref() == Some(value) {
            continue;
        }
        changed += 1;
        if let Some(table) = want
            .entry(*section)
            .or_insert_with(|| toml::Table::new().into())
            .as_table_mut()
        {
            table.insert((*key).into(), value.clone());
        }
        let line = format!("{key} = {value}");
        let header = format!("[{section}]");
        let is_header = |l: &String| l.split('#').next().unwrap_or_default().trim() == header;
        let Some(top) = lines.iter().position(is_header).map(|i| i + 1) else {
            lines.extend([String::new(), header, line]);
            continue;
        };
        let old = lines[top..]
            .iter()
            .take_while(|l| !l.trim_start().starts_with('['))
            .position(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == *key));
        match old.map(|i| &mut lines[top + i]) {
            Some(old) => {
                *old = match old.split_once('#') {
                    Some((_, comment)) => format!("{line} #{comment}"),
                    None => line,
                }
            }
            None => lines.insert(top, line),
        }
    }
    let new = lines.join("\n") + "\n";
    if new.parse::<toml::Table>().ok() != Some(want) {
        return Err(anyhow!("cannot edit this file safely, change it by hand"));
    }
    Ok((new, changed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use schema::LogLevel;

    fn set(parallel: bool, restarts: &str) -> [Setting; 2] {
        [
            ("update", "parallel", parallel.into()),
            ("update", "restart_services", restarts.into()),
        ]
    }

    #[test]
    fn saving_changes_only_the_lines_that_differ() {
        let text = "# mine\n[update]\n  parallel=false # why\nhold_console = true\n\n[scan]\nparallel = 1\n";
        let (new, changed) = with_settings(text, &set(true, "ask")).unwrap();
        assert_eq!(changed, 1, "ask is the default");
        let want = text.replace("  parallel=false # why", "parallel = true # why");
        assert_eq!(new, want);
        assert_eq!(with_settings(&new, &set(true, "ask")).unwrap(), (want, 0));
    }

    #[test]
    fn saving_adds_a_missing_key_or_section() {
        let (new, _) = with_settings("[update]\n[scan]\n", &set(true, "ask")).unwrap();
        assert_eq!(new, "[update]\nparallel = true\n[scan]\n");
        let (new, _) = with_settings("", &set(false, "never")).unwrap();
        assert_eq!(new, "\n[update]\nrestart_services = \"never\"\n");
    }

    #[test]
    fn saving_refuses_a_layout_it_cannot_edit() {
        for text in [
            "update = { parallel = false }",
            "[ update ]\nparallel = false",
        ] {
            assert!(with_settings(text, &set(true, "ask")).is_err(), "{text}");
        }
    }

    #[test]
    fn saving_writes_through_a_symlink_and_keeps_the_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("paclens-save-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("real.toml"), dir.join("config.toml"));
        fs::write(&real, "[update]\nparallel = false\n").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real, &link).unwrap();
        assert_eq!(save(&link, &set(true, "ask")).unwrap(), 1);
        assert!(link.is_symlink());
        assert_eq!(
            fs::read_to_string(&real).unwrap(),
            "[update]\nparallel = true\n"
        );
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_input_yields_all_defaults() {
        let loaded = parse_config("").unwrap();
        assert_eq!(loaded.config.general.cache_ttl, 3600);
        assert_eq!(loaded.config.general.log_keep_count, 10);
        assert!(loaded.config.sources.pacman);
        assert!(loaded.config.sources.flatpak);
        assert_eq!(loaded.config.scan.provider_timeout_secs, 10);
        assert_eq!(loaded.config.why.max_depth, 20);
        assert!(loaded.unknown_keys.is_empty());
    }

    #[test]
    fn a_source_the_config_predates_defaults_to_on() {
        // A config written before cargo existed as a source has no key for
        // it; it must come up enabled, the way a fresh install would.
        let loaded = parse_config("[sources]\npacman  = true\nflatpak = true\n").unwrap();
        assert!(loaded.config.sources.cargo, "cargo defaulted to off");
        assert!(loaded.config.sources.aur, "aur defaulted to off");
        assert!(loaded.unknown_keys.is_empty());
    }

    #[test]
    fn explicit_value_overrides_default() {
        let loaded = parse_config("[general]\ncache_ttl = 60\n").unwrap();
        assert_eq!(loaded.config.general.cache_ttl, 60);
    }

    #[test]
    fn disabled_source_is_parsed() {
        let loaded = parse_config("[sources]\nflatpak = false\n").unwrap();
        assert!(!loaded.config.sources.flatpak);
    }

    #[test]
    fn unknown_key_is_collected() {
        let loaded = parse_config("[general]\nnonsense = 1\n").unwrap();
        assert_eq!(loaded.unknown_keys, vec!["general.nonsense".to_string()]);
    }

    #[test]
    fn unknown_key_does_not_prevent_parsing() {
        let loaded = parse_config("[general]\nnonsense = 1\ncache_ttl = 99\n").unwrap();
        assert_eq!(loaded.config.general.cache_ttl, 99);
    }

    #[test]
    fn malformed_toml_errors() {
        let result = parse_config("[general\ncache_ttl = ");
        assert!(result.is_err());
    }

    #[test]
    fn extra_mapping_is_parsed() {
        let text =
            "[[overlap.extra_mappings]]\nflatpak_id = \"org.x.App\"\npacman_name = \"app\"\n";
        let loaded = parse_config(text).unwrap();
        assert_eq!(loaded.config.overlap.extra_mappings.len(), 1);
        assert_eq!(loaded.config.overlap.extra_mappings[0].pacman_name, "app");
    }

    #[test]
    fn log_level_parses_known_value() {
        let loaded = parse_config("[general]\nlog_level = \"debug\"\n").unwrap();
        assert_eq!(loaded.config.general.log_level(), LogLevel::Debug);
    }

    #[test]
    fn invalid_log_level_falls_back_to_default() {
        let loaded = parse_config("[general]\nlog_level = \"loud\"\n").unwrap();
        assert_eq!(loaded.config.general.log_level(), LogLevel::Info);
    }

    #[test]
    fn invalid_log_level_produces_validation_warning() {
        let loaded = parse_config("[general]\nlog_level = \"loud\"\n").unwrap();
        let warnings = loaded.config.validation_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("general.log_level"));
    }

    #[test]
    fn layout_and_motif_default_to_lands_subtle() {
        let update = parse_config("").unwrap().config.update;
        assert_eq!(update.layout(), Layout::Lands);
        assert_eq!(update.motif(), Motif::Subtle);
    }

    #[test]
    fn layout_accepts_each_trial_value() {
        for (raw, want) in [
            ("lands", Layout::Lands),
            ("inline", Layout::Inline),
            ("inline-grow", Layout::InlineGrow),
            ("nom", Layout::Nom),
            ("receipt", Layout::Receipt),
        ] {
            let text = format!("[update]\nlayout = \"{raw}\"\n");
            let loaded = parse_config(&text).unwrap();
            assert_eq!(loaded.config.update.layout(), want, "{raw}");
            assert!(loaded.config.validation_warnings().is_empty(), "{raw}");
        }
        assert_eq!(Layout::ALL.len(), 5);
    }

    #[test]
    fn motif_accepts_arcade() {
        let loaded = parse_config("[update]\nmotif = \"arcade\"\n").unwrap();
        assert_eq!(loaded.config.update.motif(), Motif::Arcade);
        assert_eq!(Motif::ALL.len(), 2);
    }

    #[test]
    fn invalid_layout_produces_validation_warning() {
        let loaded = parse_config("[update]\nlayout = \"sideways\"\n").unwrap();
        assert_eq!(loaded.config.update.layout(), Layout::Lands);
        let warnings = loaded.config.validation_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("update.layout"));
    }

    #[test]
    fn ignore_failures_parses_and_never_covers_pacman() {
        use crate::model::SourceId;
        let loaded =
            parse_config("[update]\nignore_failures = [\"flatpak\", \"pacman\"]\n").unwrap();
        let update = &loaded.config.update;
        assert!(update.ignores(&SourceId::flatpak()));
        assert!(!update.ignores(&SourceId::aur()));
        assert!(!update.ignores(&SourceId::pacman()));
        assert!(
            !crate::config::Config::default()
                .update
                .ignores(&SourceId::flatpak())
        );
    }

    #[test]
    fn a_removal_ignores_nothing_but_keeps_the_sudo_loop() {
        use crate::model::SourceId;
        let loaded =
            parse_config("[update]\nsudo_loop = true\nignore_failures = [\"flatpak\"]\n").unwrap();
        let removal = loaded.config.update.for_removal();
        assert!(!removal.ignores(&SourceId::flatpak()));
        assert_eq!(
            removal.loop_interval(),
            loaded.config.update.loop_interval()
        );
        assert!(removal.loop_interval().is_some());
    }

    #[test]
    fn ignore_failures_warns_on_pacman_and_unknown_ids() {
        let loaded = parse_config(
            "[update]\nignore_failures = [\"pacman\", \"flatpak-system\", \"npm\", \"aur\"]\n",
        )
        .unwrap();
        let warnings = loaded.config.validation_warnings();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("\"pacman\" is never ignored"));
        assert!(warnings[1].contains("\"flatpak-system\""));
    }

    #[test]
    fn invalid_motif_produces_validation_warning() {
        let loaded = parse_config("[update]\nmotif = \"neon\"\n").unwrap();
        assert_eq!(loaded.config.update.motif(), Motif::Subtle);
        let warnings = loaded.config.validation_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("update.motif"));
    }

    #[test]
    fn legacy_looks_load_without_warnings() {
        for name in ["plain", "bars", "solid", "color"] {
            let loaded = parse_config(&format!("[general]\nlook = {name:?}")).unwrap();
            assert!(loaded.unknown_keys.is_empty());
            assert!(loaded.config.validation_warnings().is_empty());
        }
    }

    #[test]
    fn invalid_color_theme_produces_validation_warning() {
        let loaded = parse_config("[general]\ncolor_theme = \"purple\"\n").unwrap();
        let warnings = loaded.config.validation_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("general.color_theme"));
    }

    #[test]
    fn invalid_min_confidence_produces_validation_warning() {
        let loaded = parse_config("[overlap]\nmin_confidence = \"maybe\"\n").unwrap();
        let warnings = loaded.config.validation_warnings();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("overlap.min_confidence"));
    }

    #[test]
    fn valid_config_has_no_validation_warnings() {
        let loaded = parse_config("").unwrap();
        assert!(loaded.config.validation_warnings().is_empty());
    }

    #[test]
    fn bundled_default_config_parses_cleanly() {
        let loaded = parse_config(DEFAULT_CONFIG).unwrap();
        assert!(
            loaded.unknown_keys.is_empty(),
            "bundled default has keys the schema does not know: {:?}",
            loaded.unknown_keys
        );
        assert!(loaded.config.validation_warnings().is_empty());
    }

    #[test]
    fn aur_helper_defaults_to_autodetect() {
        // Empty means autodetect. Shipping a name here would pin every user to
        // it and go stale the moment they install a different helper.
        assert!(
            parse_config("")
                .unwrap()
                .config
                .general
                .aur_helper
                .is_empty()
        );
        assert!(
            parse_config(DEFAULT_CONFIG)
                .unwrap()
                .config
                .general
                .aur_helper
                .is_empty()
        );
    }

    #[test]
    fn aur_helper_can_be_pinned() {
        let loaded = parse_config("[general]\naur_helper = \"yay\"\n").unwrap();
        assert_eq!(loaded.config.general.aur_helper, "yay");
        assert!(
            loaded.unknown_keys.is_empty(),
            "the knob must be a known key"
        );
    }
}
