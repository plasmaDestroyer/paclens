//! A helper is never run under sudo: it builds as the user and elevates by itself.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::model::{PendingUpdate, SourceId};
use crate::providers::{CommandRunner, ProviderError, pacman};

/// Variant order is detection priority; keep [`AurHelper::ALL`] the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AurHelper {
    Paru,
    Yay,
    Pikaur,
}

impl AurHelper {
    pub const ALL: [AurHelper; 3] = [AurHelper::Paru, AurHelper::Yay, AurHelper::Pikaur];

    pub fn bin(self) -> &'static str {
        match self {
            AurHelper::Paru => "paru",
            AurHelper::Yay => "yay",
            AurHelper::Pikaur => "pikaur",
        }
    }

    pub fn parse(name: &str) -> Option<AurHelper> {
        let name = name.trim().to_ascii_lowercase();
        AurHelper::ALL.into_iter().find(|h| h.bin() == name)
    }

    /// Text for the user to copy, never run by paclens. pikaur documents `--aur` only
    /// for queries, so it gets the bare `-Sc`.
    pub fn clean_command(self) -> Vec<String> {
        let mut cmd = vec![self.bin().to_string(), "-Sc".to_string()];
        if self != AurHelper::Pikaur {
            cmd.push("--aur".to_string());
        }
        cmd
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperChoice {
    Detected(AurHelper),
    Pinned(AurHelper),
    /// Configured but not installed, so detection found this one instead.
    FellBack {
        configured: String,
        to: AurHelper,
    },
    ConfiguredMissing {
        configured: String,
    },
    #[default]
    None,
}

impl HelperChoice {
    pub fn helper(&self) -> Option<AurHelper> {
        match self {
            HelperChoice::Detected(h) | HelperChoice::Pinned(h) => Some(*h),
            HelperChoice::FellBack { to, .. } => Some(*to),
            HelperChoice::ConfiguredMissing { .. } | HelperChoice::None => None,
        }
    }

    /// Plain ASCII, because `--no-color` switches to ASCII.
    pub fn note(&self) -> Option<String> {
        const INSTALL: &str = "install paru, yay or pikaur for update detection";
        match self {
            HelperChoice::Detected(_) | HelperChoice::Pinned(_) => Option::None,
            HelperChoice::FellBack { configured, to } => Some(format!(
                "aur: config asks for {configured}, which is not installed; using {}",
                to.bin()
            )),
            HelperChoice::ConfiguredMissing { configured } => Some(format!(
                "aur: config asks for {configured}, which is not installed; {INSTALL}"
            )),
            HelperChoice::None => Some(format!("aur: {INSTALL}")),
        }
    }

    /// Marks the row: a stale pin still works, so nothing else there shows it.
    pub fn differs_from_config(&self) -> bool {
        matches!(self, HelperChoice::FellBack { .. })
    }

    /// One row of the dashboard's system pane, which does not wrap.
    pub fn compact_note(&self) -> Option<String> {
        match self {
            HelperChoice::Detected(_) | HelperChoice::Pinned(_) => Option::None,
            HelperChoice::FellBack { configured, to } => {
                Some(format!("aur: no {configured}, using {}", to.bin()))
            }
            HelperChoice::ConfiguredMissing { configured } => {
                Some(format!("aur: no {configured}, no helper at all"))
            }
            HelperChoice::None => Some("aur: no helper - install paru/yay/pikaur".to_string()),
        }
    }
}

/// An unknown name counts as not installed: paclens never runs a binary
/// whose arguments it does not know.
pub fn choose(configured: &str, present: impl Fn(AurHelper) -> bool) -> HelperChoice {
    let first_present = || AurHelper::ALL.into_iter().find(|h| present(*h));
    let configured = configured.trim();
    if configured.is_empty() {
        return match first_present() {
            Some(h) => HelperChoice::Detected(h),
            None => HelperChoice::None,
        };
    }
    if let Some(pinned) = AurHelper::parse(configured)
        && present(pinned)
    {
        return HelperChoice::Pinned(pinned);
    }
    match first_present() {
        Some(to) => HelperChoice::FellBack {
            configured: configured.to_string(),
            to,
        },
        None => HelperChoice::ConfiguredMissing {
            configured: configured.to_string(),
        },
    }
}

pub fn detect(configured: &str) -> HelperChoice {
    choose(configured, |h| super::binary_on_path(h.bin()))
}

/// Build and check dependencies in a `.SRCINFO`, without version bounds,
/// with the installed package they belong to.
pub fn parse_build_deps(
    srcinfo: &str,
    installed: impl Fn(&str) -> bool,
) -> Option<(String, Vec<String>)> {
    let fields = || srcinfo.lines().filter_map(|l| l.trim().split_once(" = "));
    let owner = fields().find(|(key, value)| *key == "pkgname" && installed(value))?;
    let mut deps: Vec<String> = fields()
        .filter(|(key, _)| key.starts_with("makedepends") || key.starts_with("checkdepends"))
        .filter_map(|(_, value)| value.split(['<', '>', '=']).next())
        .map(|name| name.trim().to_string())
        .collect();
    deps.sort();
    deps.dedup();
    (!deps.is_empty()).then(|| (owner.1.to_string(), deps))
}

/// `-Syu`, never the AUR alone: that could be a partial upgrade.
pub fn update_command(helper: AurHelper) -> Vec<String> {
    vec![helper.bin().to_string(), "-Syu".to_string()]
}

/// Same version again, for when a library they link against changed under them.
pub fn rebuild_command(helper: AurHelper, names: &[String]) -> Vec<String> {
    let mut cmd = vec![helper.bin().into(), "-S".into(), "--rebuild".into()];
    cmd.extend(names.iter().cloned());
    cmd
}

/// `pacman -Qm` exits 1 with no output when there are none.
pub fn foreign_names(runner: &dyn CommandRunner) -> Result<HashSet<String>, ProviderError> {
    let out = runner
        .run("pacman", &["-Qm"])
        .map_err(|source| ProviderError::Exec {
            program: "pacman".to_string(),
            source,
        })?;
    match out.exit_code {
        0 => Ok(out
            .stdout
            .lines()
            .filter_map(|l| l.split_whitespace().next())
            .map(|n| n.to_string())
            .collect()),
        1 if out.stdout.trim().is_empty() => Ok(HashSet::new()),
        code => Err(ProviderError::CommandFailed {
            program: "pacman -Qm".to_string(),
            exit_code: code,
            stderr: out.stderr,
        }),
    }
}

/// `-Qua` exits 1 with no output when nothing is pending.
/// `devel` compares VCS packages with the upstream HEAD, which is slower.
pub fn scan_updates(
    runner: &dyn CommandRunner,
    helper: AurHelper,
    devel: bool,
) -> Result<Vec<PendingUpdate>, ProviderError> {
    let mut args = vec!["-Qua"];
    if devel {
        args.push("--devel");
    }
    let bin = helper.bin();
    let out = runner
        .run(bin, &args)
        .map_err(|source| ProviderError::Exec {
            program: bin.to_string(),
            source,
        })?;
    match out.exit_code {
        0 => Ok(pacman::parse_updates_as(&out.stdout, SourceId::aur())),
        1 if out.stdout.trim().is_empty() => Ok(Vec::new()),
        code => Err(ProviderError::CommandFailed {
            program: format!("{bin} -Qua"),
            exit_code: code,
            stderr: out.stderr,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    const QM: &str = include_str!("../../tests/fixtures/aur/qm.txt");
    const QUA: &str = include_str!("../../tests/fixtures/aur/qua.txt");
    const QUA_YAY: &str = include_str!("../../tests/fixtures/aur/qua_yay.txt");
    const QUA_PIKAUR: &str = include_str!("../../tests/fixtures/aur/qua_pikaur.txt");

    /// yay appends a `[20h47m]` age column that paru does not have.
    #[test]
    fn yay_qua_parses_despite_the_trailing_age_column() {
        assert!(
            QUA_YAY.contains('['),
            "fixture must still carry the age column"
        );
        let runner = MockRunner::new().with("yay -Qua", QUA_YAY, 0);
        let ups = scan_updates(&runner, AurHelper::Yay, false).unwrap();
        assert_eq!(ups.len(), 2);
        assert_eq!(ups[0].package_name, "t3code-bin");
        assert_eq!(ups[0].current_version, "0.0.33-1");
        assert_eq!(ups[0].available_version, "0.0.34-1");
        assert_eq!(ups[0].source_id, SourceId::aur());
    }

    /// `-Syu` leaves an IgnorePkg package alone. This is the line paru 2.2 prints.
    #[test]
    fn an_ignored_package_is_not_an_update() {
        let out = "ttf-advent-pro 3.0.0-1 -> 20131203-3 [ignored]\nfoo 1-1 -> 2-1\n";
        let runner = MockRunner::new().with("paru -Qua", out, 0);
        let ups = scan_updates(&runner, AurHelper::Paru, false).unwrap();
        assert_eq!(ups.len(), 1);
        assert_eq!(ups[0].package_name, "foo");
    }

    /// pikaur indents every row and pads its columns; `split(' ')` would give empty names.
    #[test]
    fn pikaur_qua_parses_despite_indentation_and_column_padding() {
        assert!(
            QUA_PIKAUR.starts_with(' '),
            "fixture must still carry the leading indent"
        );
        let runner = MockRunner::new().with("pikaur -Qua", QUA_PIKAUR, 0);
        let ups = scan_updates(&runner, AurHelper::Pikaur, false).unwrap();
        assert_eq!(ups.len(), 2);
        assert_eq!(ups[0].package_name, "t3code-bin");
        assert_eq!(ups[0].available_version, "0.0.34-1");
        assert!(ups.iter().all(|u| !u.package_name.is_empty()));
    }

    /// paru and yay exit 1 here; pikaur's exit code is not known, so both are accepted.
    #[test]
    fn no_updates_is_empty_for_every_helper_on_either_ending() {
        for helper in AurHelper::ALL {
            for code in [0, 1] {
                let runner = MockRunner::new().with(&format!("{} -Qua", helper.bin()), "", code);
                assert!(
                    scan_updates(&runner, helper, false)
                        .unwrap_or_else(|e| panic!("{} exit {code}: {e}", helper.bin()))
                        .is_empty(),
                    "{} exit {code} should mean no updates",
                    helper.bin()
                );
            }
        }
    }

    #[test]
    fn only_degraded_choices_carry_a_note() {
        assert_eq!(HelperChoice::Detected(AurHelper::Paru).note(), None);
        assert_eq!(HelperChoice::Pinned(AurHelper::Yay).note(), None);

        let none = HelperChoice::None.note().expect("no helper needs a note");
        assert!(none.contains("paru"), "{none}");
        assert!(none.contains("yay"), "{none}");
        assert!(none.contains("pikaur"), "{none}");
        assert!(none.contains("update detection"), "{none}");

        let fell_back = HelperChoice::FellBack {
            configured: "yay".to_string(),
            to: AurHelper::Paru,
        }
        .note()
        .expect("a stale pin needs a note");
        assert!(fell_back.contains("yay"), "must name what was configured");
        assert!(fell_back.contains("paru"), "must name what is being used");

        let missing = HelperChoice::ConfiguredMissing {
            configured: "trizen".to_string(),
        }
        .note()
        .expect("an unusable pin needs a note");
        assert!(missing.contains("trizen"), "{missing}");
        assert!(missing.contains("update detection"), "{missing}");
    }

    #[test]
    fn notes_are_plain_ascii() {
        let choices = [
            HelperChoice::None,
            HelperChoice::FellBack {
                configured: "yay".to_string(),
                to: AurHelper::Paru,
            },
            HelperChoice::ConfiguredMissing {
                configured: "trizen".to_string(),
            },
        ];
        for c in choices {
            let note = c.note().expect("degraded");
            assert!(note.is_ascii(), "note must be ASCII: {note:?}");
        }
    }

    #[test]
    fn a_stale_pin_survives_the_cache_round_trip() {
        let original = HelperChoice::FellBack {
            configured: "yay".to_string(),
            to: AurHelper::Paru,
        };
        let toml = toml::to_string(&Wrapper {
            choice: original.clone(),
        })
        .expect("serialize");
        let back: Wrapper = toml::from_str(&toml).expect("deserialize");
        assert_eq!(back.choice, original);
        assert_eq!(back.choice.helper(), Some(AurHelper::Paru));
    }

    #[derive(Serialize, Deserialize)]
    struct Wrapper {
        choice: HelperChoice,
    }

    /// 44 is the usable width of the system pane on a 100-column terminal.
    #[test]
    fn compact_notes_fit_one_row_of_the_system_pane() {
        const MAX: usize = 44;
        let choices = [
            HelperChoice::None,
            HelperChoice::FellBack {
                configured: "pikaur".to_string(),
                to: AurHelper::Paru,
            },
            HelperChoice::ConfiguredMissing {
                configured: "pikaur".to_string(),
            },
        ];
        for c in choices {
            let note = c.compact_note().expect("degraded");
            assert!(
                note.len() <= MAX,
                "compact note is {} chars, over {MAX}: {note:?}",
                note.len()
            );
            assert!(note.is_ascii(), "must be ASCII: {note:?}");
        }
        assert_eq!(HelperChoice::Detected(AurHelper::Paru).compact_note(), None);
        assert_eq!(HelperChoice::Pinned(AurHelper::Yay).compact_note(), None);
    }

    #[test]
    fn the_compact_note_names_whatever_the_long_one_does() {
        let fell_back = HelperChoice::FellBack {
            configured: "yay".to_string(),
            to: AurHelper::Paru,
        };
        let short = fell_back.compact_note().expect("degraded");
        assert!(short.contains("yay"), "must name the stale pin: {short}");
        assert!(short.contains("paru"), "must name what is used: {short}");

        let missing = HelperChoice::ConfiguredMissing {
            configured: "trizen".to_string(),
        };
        let short = missing.compact_note().expect("degraded");
        assert!(short.contains("trizen"), "{short}");

        for c in [
            HelperChoice::None,
            HelperChoice::Detected(AurHelper::Paru),
            HelperChoice::Pinned(AurHelper::Yay),
            HelperChoice::FellBack {
                configured: "yay".to_string(),
                to: AurHelper::Paru,
            },
            HelperChoice::ConfiguredMissing {
                configured: "trizen".to_string(),
            },
        ] {
            assert_eq!(
                c.note().is_some(),
                c.compact_note().is_some(),
                "long and short disagree about whether {c:?} needs a note"
            );
        }
    }

    #[test]
    fn clean_command_restricts_to_the_aur_where_the_helper_supports_it() {
        assert_eq!(
            AurHelper::Paru.clean_command(),
            vec!["paru", "-Sc", "--aur"]
        );
        assert_eq!(AurHelper::Yay.clean_command(), vec!["yay", "-Sc", "--aur"]);
        assert_eq!(AurHelper::Pikaur.clean_command(), vec!["pikaur", "-Sc"]);
    }

    #[test]
    fn no_clean_command_suppresses_confirmation() {
        for helper in AurHelper::ALL {
            assert!(
                !helper
                    .clean_command()
                    .iter()
                    .any(|a| a.contains("noconfirm")),
                "{} clean command must still prompt",
                helper.bin()
            );
        }
    }

    #[test]
    fn foreign_names_reads_qm() {
        let runner = MockRunner::new().with("pacman -Qm", QM, 0);
        let names = foreign_names(&runner).unwrap();
        assert_eq!(names.len(), 6);
        assert!(names.contains("timr-bin"));
        assert!(names.contains("visual-studio-code-bin"));
    }

    #[test]
    fn no_foreign_packages_is_empty_not_error() {
        let runner = MockRunner::new().with("pacman -Qm", "", 1);
        assert!(foreign_names(&runner).unwrap().is_empty());
    }

    #[test]
    fn qua_updates_parse_with_the_aur_source() {
        let runner = MockRunner::new().with("paru -Qua", QUA, 0);
        let ups = scan_updates(&runner, AurHelper::Paru, false).unwrap();
        assert_eq!(ups.len(), 2);
        assert_eq!(ups[0].package_name, "timr-bin");
        assert_eq!(ups[0].current_version, "1.11.0-1");
        assert_eq!(ups[0].available_version, "1.12.0-1");
        assert_eq!(ups[0].source_id, SourceId::aur());
    }

    #[test]
    fn exit_one_with_no_output_means_no_updates() {
        let runner = MockRunner::new().with("paru -Qua", "", 1);
        assert!(
            scan_updates(&runner, AurHelper::Paru, false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn devel_flag_changes_the_command() {
        let runner = MockRunner::new().with("paru -Qua --devel", QUA, 0);
        assert_eq!(
            scan_updates(&runner, AurHelper::Paru, true).unwrap().len(),
            2
        );
        assert!(scan_updates(&runner, AurHelper::Paru, false).is_err());
    }

    #[test]
    fn real_failure_is_an_error() {
        let runner = MockRunner::new().with("paru -Qua", "boom", 4);
        assert!(scan_updates(&runner, AurHelper::Paru, false).is_err());
    }

    #[test]
    fn update_command_syncs_and_upgrades_without_noconfirm() {
        let cmd = update_command(AurHelper::Paru);
        assert_eq!(cmd, vec!["paru", "-Syu"]);
        assert!(!cmd.iter().any(|a| a.contains("noconfirm")));
    }

    #[test]
    fn every_helper_gets_its_own_argv() {
        assert_eq!(update_command(AurHelper::Yay), vec!["yay", "-Syu"]);
        assert_eq!(update_command(AurHelper::Pikaur), vec!["pikaur", "-Syu"]);
    }

    #[test]
    fn update_command_never_carries_noconfirm_for_any_helper() {
        for h in AurHelper::ALL {
            assert!(
                !update_command(h).iter().any(|a| a.contains("noconfirm")),
                "{} gained --noconfirm",
                h.bin()
            );
        }
    }

    #[test]
    fn scan_updates_calls_the_helper_it_was_given() {
        let runner = MockRunner::new().with("yay -Qua", QUA, 0);
        let ups = scan_updates(&runner, AurHelper::Yay, false).unwrap();
        assert_eq!(ups.len(), 2);
        assert!(scan_updates(&runner, AurHelper::Paru, false).is_err());
    }

    #[test]
    fn pikaur_is_driven_the_same_way() {
        let runner = MockRunner::new().with("pikaur -Qua", QUA, 0);
        assert_eq!(
            scan_updates(&runner, AurHelper::Pikaur, false)
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn parse_accepts_known_names_and_rejects_the_rest() {
        assert_eq!(AurHelper::parse("paru"), Some(AurHelper::Paru));
        assert_eq!(AurHelper::parse("yay"), Some(AurHelper::Yay));
        assert_eq!(AurHelper::parse("pikaur"), Some(AurHelper::Pikaur));
        assert_eq!(AurHelper::parse("  YAY "), Some(AurHelper::Yay));
        assert_eq!(AurHelper::parse("aurman"), None);
        assert_eq!(AurHelper::parse(""), None);
    }

    #[test]
    fn bin_names_are_distinct_and_match_parse() {
        for h in AurHelper::ALL {
            assert_eq!(AurHelper::parse(h.bin()), Some(h));
        }
    }

    fn installed(set: &[AurHelper]) -> impl Fn(AurHelper) -> bool + use<'_> {
        move |h| set.contains(&h)
    }

    #[test]
    fn empty_config_detects_the_first_helper_on_path() {
        let c = choose("", installed(&[AurHelper::Paru]));
        assert_eq!(c, HelperChoice::Detected(AurHelper::Paru));
        assert_eq!(c.helper(), Some(AurHelper::Paru));
    }

    #[test]
    fn detection_prefers_paru_then_yay_then_pikaur() {
        let all = choose("", installed(&AurHelper::ALL));
        assert_eq!(all.helper(), Some(AurHelper::Paru));

        let no_paru = choose("", installed(&[AurHelper::Yay, AurHelper::Pikaur]));
        assert_eq!(no_paru.helper(), Some(AurHelper::Yay));

        let only_pikaur = choose("", installed(&[AurHelper::Pikaur]));
        assert_eq!(only_pikaur.helper(), Some(AurHelper::Pikaur));
    }

    #[test]
    fn detection_order_does_not_depend_on_the_order_given() {
        let c = choose("", installed(&[AurHelper::Pikaur, AurHelper::Yay]));
        assert_eq!(c.helper(), Some(AurHelper::Yay));
    }

    #[test]
    fn a_configured_helper_pins_it_even_when_paru_is_present() {
        let c = choose("yay", installed(&[AurHelper::Paru, AurHelper::Yay]));
        assert_eq!(c, HelperChoice::Pinned(AurHelper::Yay));
    }

    #[test]
    fn configured_but_missing_falls_back_and_reports_it() {
        let c = choose("pikaur", installed(&[AurHelper::Yay]));
        assert_eq!(
            c,
            HelperChoice::FellBack {
                configured: "pikaur".to_string(),
                to: AurHelper::Yay,
            }
        );
        assert_eq!(c.helper(), Some(AurHelper::Yay));
    }

    #[test]
    fn configured_and_nothing_installed_is_reported_not_guessed() {
        let c = choose("paru", installed(&[]));
        assert_eq!(
            c,
            HelperChoice::ConfiguredMissing {
                configured: "paru".to_string(),
            }
        );
        assert_eq!(c.helper(), None);
    }

    #[test]
    fn no_config_and_no_helper_is_none() {
        let c = choose("", installed(&[]));
        assert_eq!(c, HelperChoice::None);
        assert_eq!(c.helper(), None);
    }

    #[test]
    fn an_unknown_name_is_treated_as_missing_never_executed() {
        let c = choose("aurman", installed(&[AurHelper::Paru]));
        assert_eq!(
            c,
            HelperChoice::FellBack {
                configured: "aurman".to_string(),
                to: AurHelper::Paru,
            }
        );
        assert_eq!(c.helper(), Some(AurHelper::Paru));
    }

    #[test]
    fn whitespace_only_config_means_autodetect_not_a_pin() {
        assert_eq!(
            choose("   ", installed(&[AurHelper::Yay])),
            HelperChoice::Detected(AurHelper::Yay)
        );
    }

    #[test]
    fn a_pin_is_case_insensitive() {
        assert_eq!(
            choose("PiKaUr", installed(&[AurHelper::Paru, AurHelper::Pikaur])),
            HelperChoice::Pinned(AurHelper::Pikaur)
        );
    }

    #[test]
    fn choose_short_circuits_at_the_first_present_helper() {
        use std::cell::RefCell;
        let asked = RefCell::new(Vec::new());
        let c = choose("", |h| {
            asked.borrow_mut().push(h);
            true
        });
        assert_eq!(c.helper(), Some(AurHelper::Paru));
        assert_eq!(*asked.borrow(), vec![AurHelper::Paru]);
    }
}
