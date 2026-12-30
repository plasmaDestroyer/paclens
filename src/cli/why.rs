//! `paclens why <package>` — print the dependency explanation.
//!
//! Reads the scan cache, builds the graph, and renders the analyzer's
//! `WhyReport` through the shared `Styles` so the CLI and the TUI why pane
//! can never disagree (P5). Advisory only — prints, never acts.

use std::path::Path;

use super::output::{self, Kind, OutputFormat};

use crate::analyzer::{self, DepGraph, Verdict, WhyDetail, WhyReport, tree_lines};
use crate::cli::style::Styles;
use crate::config::Config;
use crate::model::InstallReason;
use crate::providers::SystemCommandRunner;
use crate::scanner;

pub fn run(
    config: &Config,
    refresh: bool,
    config_path: Option<&Path>,
    package: &str,
    format: OutputFormat,
    styles: &Styles,
) -> anyhow::Result<()> {
    let runner = SystemCommandRunner::new(config.scan.provider_timeout_secs);
    let scan = scanner::load_or_scan(&runner, config, refresh, config_path)?;
    let graph = DepGraph::build(&scan);
    let mut report = analyzer::why(&scan, &graph, package, config.why.max_depth);

    let log = crate::cli::history::read_tail(
        Path::new(crate::cli::history::PACMAN_LOG),
        crate::cli::history::TAIL_BYTES,
    )
    .map(|text| analyzer::history::parse(&text))
    .unwrap_or_default();
    analyzer::cached::annotate(
        &mut report,
        &scan,
        &log,
        crate::executor::sudo::detect(config),
    );
    match &report {
        WhyReport::NotFound {
            package,
            suggestion,
        } => {
            let hint = match suggestion {
                Some(s) => format!(" — did you mean {s:?}?"),
                None => String::new(),
            };
            let why = format!("no installed package is called {package:?}{hint}");
            Err(Kind::NotFound.stop(why))
        }
        WhyReport::Found(detail) => {
            if format == OutputFormat::Json {
                print!("{}", render_json(detail)?);
                return Ok(());
            }
            print!(
                "{}",
                render_report(
                    &report,
                    config.why.show_transitive,
                    analyzer::history::package_summary(&log, &detail.package).as_deref(),
                    styles
                )
            );
            Ok(())
        }
    }
}

fn render_json(detail: &WhyDetail) -> anyhow::Result<String> {
    #[derive(serde::Serialize)]
    struct Payload<'a> {
        report: &'a WhyDetail,
    }
    output::json("why", &Payload { report: detail })
}

/// Render a found report (any source). Pure for
/// testability.
fn render_report(
    report: &WhyReport,
    show_transitive: bool,
    history: Option<&str>,
    s: &Styles,
) -> String {
    match report {
        WhyReport::Found(p) => render_detail(p, show_transitive, history, s),
        WhyReport::NotFound { .. } => String::new(), // handled by the caller
    }
}

fn render_detail(
    p: &WhyDetail,
    show_transitive: bool,
    history: Option<&str>,
    s: &Styles,
) -> String {
    let flatpak = p.source_id == crate::model::SourceId::flatpak();
    // The answer first: the verdict, wearing the weakest link's label (P3).
    // That label is also why tree edges below go unmarked when confirmed —
    // a confirmed verdict means every link in it is confirmed.
    let verdict = match p.verdict {
        Verdict::LikelySafe => s.summary_ok(&p.verdict.to_string()),
        Verdict::IsADependency => s.summary_updates(&p.verdict.to_string()),
        Verdict::Unclear => s.error(&p.verdict.to_string()),
    };
    let verdict = if p.downgrades.is_empty() {
        verdict
    } else {
        format!("removal: {verdict}")
    };
    let mut out = format!(
        "{} {} {verdict} {}\n",
        s.title(&p.package),
        s.dim(s.bullet()),
        s.dim(&format!("[{}]", p.confidence))
    );

    let reason = if flatpak {
        if p.runtime {
            "runtime, shared by the apps that depend on it".to_string()
        } else {
            "app (self-contained)".to_string()
        }
    } else if p.caps.install_reason {
        match p.reason {
            InstallReason::Explicit => "explicitly installed".to_string(),
            InstallReason::Dependency => match p.depth_from_explicit {
                Some(d) => format!(
                    "dependency, {d} hop{} from an explicit install",
                    if d == 1 { "" } else { "s" }
                ),
                None => "dependency, nothing explicit reaches it".to_string(),
            },
            InstallReason::Unknown => "install reason unknown".to_string(),
        }
    } else {
        "install reason not recorded".to_string()
    };
    out.push_str(&format!(
        "  {} {} {reason}\n",
        p.source_id,
        s.dim(s.bullet())
    ));
    if p.caps.dependency_graph
        && let Some(history) = history
    {
        out.push_str(&field(s, "history", &s.dim(history)));
    }
    for caveat in &p.caveats {
        out.push_str(&field(s, "caveat", &s.summary_updates(caveat)));
    }
    if let Some(link) = &p.comments {
        out.push_str(&field(s, "comments", &s.dim(link)));
    }
    for archive in &p.downgrades {
        out.push_str(&field(s, "downgrade", &archive.evidence()));
        out.push_str(&archive.command);
        out.push('\n');
    }
    if !p.commands.is_empty() {
        out.push_str(&field(s, "commands", &p.commands.join(", ")));
    }
    for line in &p.copies {
        out.push_str(&field(s, "duplicate", &s.summary_updates(line)));
    }

    if p.confidence == crate::model::Confidence::Unknown || p.verdict == Verdict::Unclear {
        out.push_str(&field(s, "needed by", "reverse dependencies unavailable"));
        out.push_str(&field(s, "removing", "impact unknown"));
        return out;
    }
    let tree = show_transitive && !p.tree.is_empty();
    let needed = if p.required_by.is_empty() {
        "nothing".to_string()
    } else if tree {
        let direct = p.required_by.len();
        let total = p.transitive_required_by.len();
        if total > direct {
            format!("{direct} directly {} {total} in total", s.bullet())
        } else {
            format!("{direct} directly")
        }
    } else {
        name_list(&p.required_by, s)
    };
    out.push_str(&field(s, "needed by", &needed));
    if tree {
        for line in tree_lines(&p.tree, s.tree_glyphs()) {
            let label = match line.confidence {
                Some(c) if c != crate::model::Confidence::Confirmed => {
                    format!(" {}", s.dim(&format!("[{c}]")))
                }
                _ => String::new(),
            };
            let name = if line.confidence.is_some() {
                line.name
            } else {
                s.dim(&line.name)
            };
            out.push_str(&format!("    {}{name}{label}\n", s.dim(&line.prefix)));
        }
    }

    let removing = if flatpak {
        if p.would_remove.is_empty() {
            "leaves nothing unused".to_string()
        } else {
            format!(
                "leaves {} unused {} then flatpak uninstall --unused",
                name_list(&p.would_remove, s),
                s.bullet()
            )
        }
    } else {
        let breaks = match p.required_by.len() {
            0 => "breaks nothing".to_string(),
            n => format!("breaks {n}"),
        };
        format!(
            "{breaks} {} orphans {}",
            s.bullet(),
            name_list(&p.would_remove, s)
        )
    };
    out.push_str(&field(s, "removing", &removing));
    // A removal hint only where the source has a one-liner worth printing,
    // and never for a runtime — removing one breaks whatever shares it.
    if let (Some(hint), false) = (p.caps.removal_hint, p.runtime) {
        out.push_str(&field(s, "removal", &format!("{hint} {}", p.package)));
    }
    out
}

/// `  label      value`, the label dimmed and padded to one column.
fn field(s: &Styles, label: &str, value: &str) -> String {
    format!("  {} {value}\n", s.dim(&format!("{label:10}")))
}

/// Comma list, capped at 8 names with a dim "… n more"; "nothing" when empty.
fn name_list(names: &[String], s: &Styles) -> String {
    if names.is_empty() {
        return "nothing".to_string();
    }
    let shown: Vec<&str> = names.iter().take(8).map(|n| n.as_str()).collect();
    let mut out = shown.join(", ");
    if names.len() > 8 {
        out.push_str(&s.dim(&format!(" … {} more", names.len() - 8)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::TreeNode;
    use crate::config::ColorTheme;
    use crate::model::{Confidence, SourceId};

    fn plain() -> Styles {
        Styles::resolve(false, ColorTheme::Dark, false)
    }

    fn base() -> WhyDetail {
        WhyDetail {
            package: "firefox".to_string(),
            source_id: SourceId::pacman(),
            caps: crate::model::SourceKind::Pacman.capabilities(),
            runtime: false,
            caveats: Vec::new(),
            comments: None,
            downgrades: Vec::new(),
            commands: Vec::new(),
            copies: Vec::new(),
            reason: InstallReason::Explicit,
            required_by: Vec::new(),
            transitive_required_by: Vec::new(),
            depth_from_explicit: Some(0),
            would_remove: Vec::new(),
            tree: Vec::new(),
            verdict: Verdict::LikelySafe,
            confidence: Confidence::Confirmed,
        }
    }

    #[test]
    fn downgrade_text_and_schema_one_json_share_commands() {
        let mut d = base();
        d.downgrades.push(analyzer::cached::Downgrade {
            version: "1-1".into(),
            path: "/cache dir/a".into(),
            previous: false,
            signature_present: false,
            command: "sudo pacman -U '/cache dir/a'".into(),
        });
        let text = render_detail(&d, false, None, &plain());
        assert!(text.contains("removal: likely safe"));
        assert!(text.contains("no matching .sig"));
        assert!(text.contains("unconfirmed by log"));
        let json: serde_json::Value = serde_json::from_str(&render_json(&d).unwrap()).unwrap();
        assert_eq!(json["schema"], 1);
        let row = &json["report"]["downgrades"][0];
        assert_eq!(row["command"], "sudo pacman -U '/cache dir/a'");
        assert!(
            text.lines()
                .any(|line| Some(line) == row["command"].as_str())
        );
        assert_eq!(row["signature_present"], false);
    }

    #[test]
    fn json_carries_report_and_edge_confidence() {
        let mut detail = base();
        detail.tree.push(TreeNode {
            name: "app".into(),
            confidence: Confidence::Unknown,
            children: Vec::new(),
            truncated: 2,
        });
        detail.confidence = Confidence::Unknown;
        detail.verdict = Verdict::Unclear;
        let json: serde_json::Value = serde_json::from_str(&render_json(&detail).unwrap()).unwrap();
        assert_eq!(json["schema"], 1);
        assert_eq!(json["command"], "why");
        assert_eq!(json["report"]["package"], "firefox");
        assert_eq!(json["report"]["source_id"], "pacman");
        assert_eq!(json["report"]["confidence"], "unknown");
        assert_eq!(json["report"]["verdict"], "unclear");
        assert_eq!(json["report"]["tree"][0]["confidence"], "unknown");
        assert_eq!(json["report"]["tree"][0]["truncated"], 2);
    }

    #[test]
    fn explicit_safe_report_matches_the_spec_shape() {
        let text = render_report(&WhyReport::Found(base()), true, None, &plain());
        // The verdict leads; the facts behind it follow.
        assert!(
            text.starts_with("firefox · likely safe [confirmed]\n"),
            "{text}"
        );
        assert!(text.contains("pacman · explicitly installed"), "{text}");
        assert!(text.contains("needed by  nothing"), "{text}");
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn dependency_report_shows_depth_breakage_and_yellow_verdict() {
        let p = WhyDetail {
            package: "glibc".to_string(),
            reason: InstallReason::Dependency,
            required_by: vec!["firefox".to_string(), "readline".to_string()],
            transitive_required_by: vec![
                "bash".to_string(),
                "firefox".to_string(),
                "readline".to_string(),
            ],
            depth_from_explicit: Some(1),
            would_remove: Vec::new(),
            tree: vec![
                TreeNode {
                    name: "firefox".to_string(),
                    confidence: Confidence::Confirmed,
                    children: Vec::new(),
                    truncated: 0,
                },
                TreeNode {
                    name: "readline".to_string(),
                    confidence: Confidence::Confirmed,
                    children: vec![TreeNode {
                        name: "bash".to_string(),
                        confidence: Confidence::Confirmed,
                        children: Vec::new(),
                        truncated: 0,
                    }],
                    truncated: 0,
                },
            ],
            verdict: Verdict::IsADependency,
            confidence: Confidence::Confirmed,
            ..base()
        };
        let text = render_report(&WhyReport::Found(p), true, None, &plain());
        assert!(
            text.contains("dependency, 1 hop from an explicit install"),
            "{text}"
        );
        assert!(
            text.contains("needed by  2 directly · 3 in total"),
            "{text}"
        );
        // Confirmed links go unmarked: the verdict's label covers them.
        assert!(text.contains("├─ firefox\n"), "{text}");
        assert!(text.contains("└─ readline\n"), "{text}");
        assert!(
            text.contains("   └─ bash\n"),
            "nested indent missing:\n{text}"
        );
        assert!(
            !text.contains("] \n") && !text.contains("firefox ["),
            "{text}"
        );
        assert!(text.contains("removing   breaks 2"), "{text}");
        // Each fact once: the dependents are not listed a second time.
        assert_eq!(text.matches("firefox").count(), 1, "{text}");
        assert!(text.contains("is a dependency [confirmed]"), "{text}");
    }

    #[test]
    fn chain_respects_the_config_toggle() {
        let p = WhyDetail {
            required_by: vec!["a".to_string()],
            transitive_required_by: vec!["a".to_string(), "b".to_string()],
            tree: vec![TreeNode {
                name: "a".to_string(),
                confidence: Confidence::Confirmed,
                children: Vec::new(),
                truncated: 0,
            }],
            verdict: Verdict::IsADependency,
            ..base()
        };
        let on = render_report(&WhyReport::Found(p.clone()), true, None, &plain());
        let off = render_report(&WhyReport::Found(p), false, None, &plain());
        assert!(on.contains("─ "), "{on}");
        assert!(!off.contains("─ "), "{off}");
    }

    #[test]
    fn unclear_report_wears_the_unknown_label() {
        let p = WhyDetail {
            reason: InstallReason::Unknown,
            verdict: Verdict::Unclear,
            confidence: Confidence::Unknown,
            ..base()
        };
        let text = render_report(&WhyReport::Found(p), true, None, &plain());
        assert!(
            text.contains("unclear — check manually [unknown]"),
            "{text}"
        );
    }

    #[test]
    fn history_renders_as_a_field_and_is_omitted_when_the_log_is_silent() {
        let summary = "installed 2026-05-29, upgraded once, last 2026-09-03";
        let with = render_report(&WhyReport::Found(base()), true, Some(summary), &plain());
        assert!(with.contains("history "), "{with}");
        assert!(with.contains(summary), "{with}");
        let without = render_report(&WhyReport::Found(base()), true, None, &plain());
        assert!(!without.contains("history "), "{without}");
    }

    #[test]
    fn long_lists_are_capped_with_a_more_marker() {
        let names: Vec<String> = (0..12).map(|i| format!("pkg{i}")).collect();
        let text = name_list(&names, &plain());
        assert!(text.contains("pkg7"), "{text}");
        assert!(!text.contains("pkg8,"), "{text}");
        assert!(text.contains("… 4 more"), "{text}");
    }

    #[test]
    fn a_graphless_source_lists_its_commands_and_duplicates() {
        let p = WhyDetail {
            commands: vec!["graphify".to_string(), "graphify-mcp".to_string()],
            copies: vec!["graphify also from brew; brew runs first".to_string()],
            ..base()
        };
        let out = render_detail(&p, true, None, &plain());
        assert!(out.contains("commands   graphify, graphify-mcp"), "{out}");
        assert!(
            out.contains("duplicate  graphify also from brew; brew runs first"),
            "{out}"
        );
    }

    #[test]
    fn aur_caveats_render_as_fields() {
        let p = WhyDetail {
            package: "timr-bin".to_string(),
            source_id: SourceId::aur(),
            caveats: vec!["VCS package — the version is a build snapshot".to_string()],
            ..base()
        };
        let text = render_report(&WhyReport::Found(p), true, None, &plain());
        assert!(text.contains("aur"), "{text}");
        assert!(text.contains("caveat     VCS package"), "{text}");
        assert!(
            text.contains("explicitly installed"),
            "aur must use the alpm reason wording:\n{text}"
        );
        assert!(!text.contains("flatpak uninstall"), "{text}");
    }

    #[test]
    fn unknown_impact_hides_removal_and_unrelated_history() {
        // The bug this pins: `why` read "no install reason" as "must be
        // flatpak", so a crate came out described as a self-contained flatpak
        // app. Cargo records the reason — everything was asked for by name.
        let p = WhyDetail {
            package: "tack".to_string(),
            verdict: Verdict::Unclear,
            confidence: Confidence::Unknown,
            source_id: SourceId::cargo(),
            caps: crate::model::SourceKind::Cargo.capabilities(),
            reason: InstallReason::Explicit,
            caveats: vec![
                "installed from a local path or git — no published version to compare against"
                    .to_string(),
            ],
            ..base()
        };
        let text = render_report(&WhyReport::Found(p), true, Some("unrelated"), &plain());
        assert!(text.contains("explicitly installed"), "{text}");
        assert!(!text.contains("flatpak"), "described as a flatpak:\n{text}");
        assert!(
            text.contains("reverse dependencies unavailable")
                && !text.contains("nothing")
                && !text.contains("uninstall")
                && !text.contains("unrelated"),
            "{text}"
        );
        assert!(text.contains("no published version"), "{text}");
    }

    #[test]
    fn unknown_source_does_not_inherit_flatpak_reason() {
        let p = WhyDetail {
            package: "tool".to_string(),
            source_id: SourceId("other".to_string()),
            caps: crate::model::SourceCapabilities::UNKNOWN,
            ..base()
        };
        let text = render_report(&WhyReport::Found(p), false, None, &plain());
        assert!(text.contains("install reason not recorded"), "{text}");
        assert!(!text.contains("flatpak app"), "{text}");
    }

    #[test]
    fn flatpak_app_report_says_self_contained_with_uninstall_hint() {
        let p = WhyDetail {
            package: "org.gnome.Calculator".to_string(),
            source_id: SourceId::flatpak(),
            caps: crate::model::SourceKind::Flatpak.capabilities(),
            reason: InstallReason::Unknown,
            would_remove: vec!["org.gnome.Platform".to_string()],
            ..base()
        };
        let text = render_report(&WhyReport::Found(p), true, None, &plain());
        assert!(text.contains("flatpak · app (self-contained)"), "{text}");
        assert!(
            text.contains("flatpak uninstall org.gnome.Calculator"),
            "{text}"
        );
        assert!(text.contains("flatpak"), "{text}");
        assert!(text.contains("org.gnome.Platform"), "{text}");
        // `flatpak uninstall` leaves the runtime installed; it only goes unused.
        assert!(text.contains("leaves org.gnome.Platform unused"), "{text}");
        assert!(text.contains("flatpak uninstall --unused"), "{text}");
        assert!(!text.contains("orphans"), "{text}");
        assert!(!text.contains("unknown"), "no unclear leak: {text}");
    }

    #[test]
    fn flatpak_runtime_report_shows_inferred_dependents() {
        let p = WhyDetail {
            package: "org.gnome.Platform".to_string(),
            source_id: SourceId::flatpak(),
            caps: crate::model::SourceKind::Flatpak.capabilities(),
            runtime: true,
            reason: InstallReason::Unknown,
            required_by: vec!["org.gnome.Calculator".to_string()],
            tree: vec![TreeNode {
                name: "org.gnome.Calculator".to_string(),
                confidence: Confidence::Inferred,
                children: Vec::new(),
                truncated: 0,
            }],
            verdict: Verdict::IsADependency,
            confidence: Confidence::Inferred,
            ..base()
        };
        let text = render_report(&WhyReport::Found(p), true, None, &plain());
        assert!(text.contains("flatpak · runtime"), "{text}");
        assert!(
            text.contains("org.gnome.Calculator [inferred]"),
            "tree edge label missing: {text}"
        );
        assert!(text.contains("is a dependency [inferred]"), "{text}");
        assert!(
            !text.contains("flatpak uninstall"),
            "no hint for runtimes: {text}"
        );
    }
}
