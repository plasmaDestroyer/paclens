//! `paclens overlaps` — list detected Flatpak/native overlaps.
//!
//! Advisory only: no suggested actions, no remove prompts.
//! Rendering goes through the shared `Styles`; the confidence label sits
//! inline with the match method, per the confidence model's rule 2.

use std::path::Path;

use super::output::{self, OutputFormat};

use crate::analyzer;
use crate::cli::style::Styles;
use crate::config::Config;
use crate::config::schema::MinConfidence;
use crate::model::{InstallReason, OverlapCandidate, PrimaryHeuristic, ScanResult};
use crate::providers::SystemCommandRunner;
use crate::scanner;

pub fn run(
    config: &Config,
    refresh: bool,
    config_path: Option<&Path>,
    format: OutputFormat,
    styles: &Styles,
) -> anyhow::Result<()> {
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let scan = scanner::load_or_scan(&runner, config, refresh, config_path)?;
    let overlaps = analyzer::detect_overlaps(
        &scan,
        &config.overlap.ignore,
        &config.overlap.extra_mappings,
    );
    let min = config.overlap.min_confidence();
    if format == OutputFormat::Json {
        print!("{}", render_json(&overlaps, &scan, min)?);
        return Ok(());
    }
    print!("{}", render_overlaps(&overlaps, &scan, min, styles));
    // The same command from two sources (#18): the other kind of
    // installed-twice, decided by PATH rather than by which app you launch.
    let shadows = crate::analyzer::shadows::lines(&scan.shadows);
    if !shadows.is_empty() {
        println!();
        for line in shadows {
            println!("{line}");
        }
    }
    Ok(())
}

fn visible_overlaps(overlaps: &[OverlapCandidate], min: MinConfidence) -> Vec<&OverlapCandidate> {
    overlaps
        .iter()
        .filter(|o| min.allows(o.confidence))
        .collect()
}

// A failed provider can leave useful partial rows. Keep those rows but
// never report a clean scan when evidence for apps or commands is missing.
fn incomplete_sources(scan: &ScanResult) -> Vec<&str> {
    use crate::model::SourceKind;
    scan.sources
        .iter()
        .filter(|source| {
            matches!(
                source.kind,
                SourceKind::Pacman
                    | SourceKind::Aur
                    | SourceKind::Flatpak
                    | SourceKind::Cargo
                    | SourceKind::Rustup
                    | SourceKind::Brew
                    | SourceKind::GoBin
                    | SourceKind::Uv
            ) && (scan.overlap_failures.contains(&source.id) || source.unchecked())
        })
        .map(|source| source.id.as_str())
        .collect()
}

fn render_json(
    overlaps: &[OverlapCandidate],
    scan: &ScanResult,
    min: MinConfidence,
) -> anyhow::Result<String> {
    #[derive(serde::Serialize)]
    struct Payload<'a> {
        overlaps: Vec<&'a OverlapCandidate>,
        shadows: &'a [crate::analyzer::shadows::Shadow],
        incomplete_sources: Vec<&'a str>,
    }
    output::json(
        "overlaps",
        &Payload {
            overlaps: visible_overlaps(overlaps, min),
            shadows: &scan.shadows,
            incomplete_sources: incomplete_sources(scan),
        },
    )
}

fn render_overlaps(
    overlaps: &[OverlapCandidate],
    scan: &ScanResult,
    min: MinConfidence,
    s: &Styles,
) -> String {
    let shown = visible_overlaps(overlaps, min);

    let mut out = String::new();
    let missing = incomplete_sources(scan);
    if !missing.is_empty() {
        out.push_str(&s.warned(&format!(
            "overlap check incomplete ({}) - see paclens status",
            missing.join(", ")
        )));
        out.push('\n');
    }
    let headline = if shown.is_empty() && !missing.is_empty() {
        s.dim("no app matches to show from partial results")
    } else if shown.is_empty() {
        if !overlaps.is_empty() {
            s.dim("no app overlaps meet the confidence filter")
        } else if !scan.shadows.is_empty() {
            s.dim("no Flatpak/native app overlaps")
        } else {
            s.summary_ok("no overlaps detected")
        }
    } else {
        let n = shown.len();
        s.summary_updates(&format!(
            "{n} overlap{} detected",
            if n == 1 { "" } else { "s" }
        ))
    };
    out.push_str(&format!("{}\n", headline));

    for o in &shown {
        out.push('\n');
        out.push_str(&render_one(o, scan, s));
    }

    if !shown.is_empty() {
        out.push_str(&format!(
            "\n{}\n",
            s.dim("paclens migrate <name> shows where each side keeps its data")
        ));
    }
    let n = scan.shadows.len();
    if n > 0 {
        let summary = format!(
            "{n} command{} with multiple copies",
            if n == 1 { "" } else { "s" }
        );
        out.push_str(&format!("\n{}\n", s.title(&summary)));
    }
    out
}

fn render_one(o: &OverlapCandidate, scan: &ScanResult, s: &Styles) -> String {
    let mut out = String::new();
    out.push_str(&format!("{}\n", s.title(&o.display_name)));

    if let Some(native) = &o.native_package {
        let reason = match install_reason(scan, &native.name) {
            Some(InstallReason::Explicit) => ", explicit",
            Some(InstallReason::Dependency) => ", dependency",
            _ => "",
        };
        out.push_str(&field(
            s,
            "native",
            &format!(
                "{} {}  ({}{reason})",
                native.name, native.version, native.source_id
            ),
        ));
    }
    if let Some(app) = &o.flatpak_app {
        out.push_str(&field(
            s,
            "flatpak",
            &format!("{} {}  ({})", app.name, app.version, app.source_id),
        ));
    }
    out.push_str(&format!(
        "  {}   {} {}\n",
        s.dim(&format!("{:9}", "match:")),
        o.match_method,
        s.dim(&format!("[{}]", o.confidence)),
    ));

    let primary = match o.tradeoff.likely_primary {
        PrimaryHeuristic::Native => "native (explicit install)".to_string(),
        PrimaryHeuristic::Flatpak => "flatpak (profile in use)".to_string(),
        PrimaryHeuristic::Unknown => format!("unknown {}", s.dim("— check both profiles")),
    };
    out.push_str(&field(s, "primary", &primary));
    out.push_str(&field(
        s,
        "tradeoff",
        "native has full system integration; flatpak has sandboxing (portal-gated)",
    ));
    out
}

fn field(s: &Styles, label: &str, value: &str) -> String {
    format!(
        "  {}   {value}\n",
        s.dim(&format!("{:9}", format!("{label}:")))
    )
}

fn install_reason(scan: &ScanResult, name: &str) -> Option<InstallReason> {
    scan.packages
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.install_reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ColorTheme;
    use crate::model::Confidence;
    use crate::model::{
        CacheSizes, MatchMethod, Package, PackageRef, SCHEMA_VERSION, SourceId, Tradeoff,
    };
    use chrono::Utc;

    fn plain() -> Styles {
        Styles::resolve(false, ColorTheme::Dark, false)
    }

    fn scan() -> ScanResult {
        ScanResult {
            schema_version: SCHEMA_VERSION,
            scanned_at: Utc::now(),
            sources: vec![
                crate::model::Source {
                    id: SourceId::pacman(),
                    kind: crate::model::SourceKind::Pacman,
                    available: true,
                    last_scanned: Some(Utc::now()),
                    accurate_updates: true,
                    scan_error: None,
                },
                crate::model::Source {
                    id: SourceId::aur(),
                    kind: crate::model::SourceKind::Aur,
                    available: true,
                    last_scanned: Some(Utc::now()),
                    accurate_updates: true,
                    scan_error: None,
                },
                crate::model::Source {
                    id: SourceId::flatpak(),
                    kind: crate::model::SourceKind::Flatpak,
                    available: true,
                    last_scanned: Some(Utc::now()),
                    accurate_updates: true,
                    scan_error: None,
                },
            ],
            packages: vec![Package {
                installation: None,
                flatpak_ref: None,
                repo_version: None,
                scope: None,
                name: "firefox".to_string(),
                version: "128.0-1".to_string(),
                source_id: SourceId::pacman(),
                install_reason: InstallReason::Explicit,
                size_bytes: None,
                description: None,
                depends_on: Vec::new(),
                required_by: Vec::new(),
                optional_deps: Vec::new(),
                provides: Vec::new(),
                runtime: false,
                foreign: false,
                signed: true,
                packager: None,
            }],
            updates: Vec::new(),
            cached_archives: None,
            pacman_estimate: None,
            npm_prefix: None,
            aur_only: Default::default(),
            services_checked: false,
            pacfiles_checked: false,
            cache_sizes: CacheSizes::default(),
            flatpak_profile_sizes: Default::default(),
            profile_dir_sizes: Default::default(),
            aur_helper: crate::providers::aur::HelperChoice::Detected(
                crate::providers::aur::AurHelper::Paru,
            ),
            kernel: None,
            pacfiles: Vec::new(),
            stale_processes: Vec::new(),
            repo_arch: Default::default(),
            news: Vec::new(),
            mirror: None,
            overlap_failures: Default::default(),
            build_deps: Default::default(),
            check_ms: Default::default(),
            shadows: Vec::new(),
        }
    }

    fn overlap(confidence: Confidence, method: MatchMethod) -> OverlapCandidate {
        OverlapCandidate {
            display_name: "Firefox".to_string(),
            native_package: Some(PackageRef {
                installation: None,
                flatpak_ref: None,
                scope: None,
                name: "firefox".to_string(),
                version: "128.0-1".to_string(),
                source_id: SourceId::pacman(),
            }),
            flatpak_app: Some(PackageRef {
                installation: None,
                flatpak_ref: None,
                scope: None,
                name: "org.mozilla.firefox".to_string(),
                version: "128.0".to_string(),
                source_id: SourceId::flatpak(),
            }),
            match_method: method,
            confidence,
            tradeoff: Tradeoff {
                native_version: Some("128.0-1".to_string()),
                flatpak_version: Some("128.0".to_string()),
                likely_primary: PrimaryHeuristic::Native,
                ..Tradeoff::default()
            },
        }
    }

    #[test]
    fn json_uses_the_text_confidence_filter() {
        let overlaps = vec![
            overlap(Confidence::Confirmed, MatchMethod::KnownMap),
            overlap(Confidence::Unknown, MatchMethod::DisplayNameMatch),
        ];
        let json: serde_json::Value = serde_json::from_str(
            &render_json(&overlaps, &scan(), MinConfidence::Inferred).unwrap(),
        )
        .unwrap();
        assert_eq!(json["schema"], 1);
        assert_eq!(json["command"], "overlaps");
        assert_eq!(json["overlaps"].as_array().unwrap().len(), 1);
        assert_eq!(json["overlaps"][0]["native_package"]["name"], "firefox");
        assert_eq!(json["overlaps"][0]["confidence"], "confirmed");
        assert_eq!(
            json.pointer("/overlaps/0/tradeoff/flatpak_profile_size_bytes"),
            Some(&serde_json::Value::Null)
        );
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&overlaps, &scan(), MinConfidence::Unknown).unwrap())
                .unwrap();
        assert_eq!(json["overlaps"].as_array().unwrap().len(), 2);
        assert_eq!(json["overlaps"][1]["confidence"], "unknown");
    }

    #[test]
    fn conflicting_versions_render_unknown() {
        let mut o = overlap(Confidence::Confirmed, MatchMethod::KnownMap);
        o.flatpak_app.as_mut().unwrap().version = "unknown".into();
        o.tradeoff.flatpak_version = None;
        assert!(render_one(&o, &scan(), &plain()).contains("org.mozilla.firefox unknown"));
    }
    #[test]
    fn renders_the_spec_shape_with_confidence_inline() {
        let overlaps = vec![overlap(Confidence::Confirmed, MatchMethod::KnownMap)];
        let text = render_overlaps(&overlaps, &scan(), MinConfidence::Inferred, &plain());
        assert!(text.contains("1 overlap detected"), "{text}");
        assert!(text.contains("Firefox"), "{text}");
        assert!(
            text.contains("firefox 128.0-1  (pacman, explicit)"),
            "{text}"
        );
        assert!(
            text.contains("org.mozilla.firefox 128.0  (flatpak)"),
            "{text}"
        );
        assert!(text.contains("known map [confirmed]"), "{text}");
        assert!(text.contains("native (explicit install)"), "{text}");
        assert!(text.contains("sandboxing"), "{text}");
        assert!(!text.contains("never removes"), "{text}");
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn command_duplicates_never_get_a_clean_headline() {
        let mut scan = scan();
        scan.shadows.push(crate::analyzer::shadows::Shadow {
            bin: "rg".into(),
            runs_dir: None,
            copies: vec![],
        });
        let text = render_overlaps(&[], &scan, MinConfidence::Inferred, &plain());
        assert!(
            text.contains("no Flatpak/native app overlaps") && text.contains("1 command"),
            "{text}"
        );
        assert!(!text.contains("no overlaps detected"));
    }
    #[test]
    fn failed_or_unchecked_inventory_cannot_report_clean_overlaps() {
        let mut data = scan();
        data.sources[0].scan_error = Some("inventory failed".into());
        data.overlap_failures.insert(SourceId::pacman());
        data.sources[2].last_scanned = None;
        let text = render_overlaps(&[], &data, MinConfidence::Inferred, &plain());
        assert!(
            text.contains("overlap check incomplete (pacman, flatpak)")
                && !text.contains("no overlaps detected"),
            "{text}"
        );
        let rows = [overlap(Confidence::Confirmed, MatchMethod::KnownMap)];
        let partial = render_overlaps(&rows, &data, MinConfidence::Inferred, &plain());
        assert!(partial.contains("incomplete") && partial.contains("Firefox"));
        let json: serde_json::Value =
            serde_json::from_str(&render_json(&rows, &data, MinConfidence::Inferred).unwrap())
                .unwrap();
        assert_eq!(
            json["incomplete_sources"],
            serde_json::json!(["pacman", "flatpak"])
        );
    }
    #[test]
    fn empty_report_is_a_green_no() {
        let text = render_overlaps(&[], &scan(), MinConfidence::Inferred, &plain());
        assert!(text.contains("no overlaps detected"), "{text}");
        assert!(!text.contains("advisory"), "{text}");
    }

    #[test]
    fn min_confidence_floor_hides_weaker_matches() {
        let overlaps = vec![
            overlap(Confidence::Confirmed, MatchMethod::KnownMap),
            overlap(Confidence::Unknown, MatchMethod::DisplayNameMatch),
        ];
        let default_floor = render_overlaps(&overlaps, &scan(), MinConfidence::Inferred, &plain());
        assert!(
            default_floor.contains("1 overlap detected"),
            "{default_floor}"
        );
        assert!(!default_floor.contains("display-name"), "{default_floor}");

        let everything = render_overlaps(&overlaps, &scan(), MinConfidence::Unknown, &plain());
        assert!(everything.contains("2 overlaps detected"), "{everything}");
        assert!(
            everything.contains("display-name match [unknown]"),
            "{everything}"
        );

        let strict = render_overlaps(&overlaps, &scan(), MinConfidence::Confirmed, &plain());
        assert!(strict.contains("1 overlap detected"), "{strict}");
    }
}
