use super::*;
use crate::model::{
    CacheSizes, InstallReason, Package, PendingUpdate, SCHEMA_VERSION, ScanResult, Source,
    SourceId, SourceKind,
};
use crate::tui::app::{AppOptions, ExecKind};
use crate::tui::theme::Theme;
use chrono::Utc;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

fn pkg(name: &str, source: SourceId) -> Package {
    Package {
        installation: None,
        flatpak_ref: None,
        repo_version: None,
        scope: None,
        name: name.to_string(),
        version: "1".to_string(),
        source_id: source,
        install_reason: InstallReason::Unknown,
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
    }
}

fn upd(name: &str, cur: &str, new: &str, source: SourceId) -> PendingUpdate {
    PendingUpdate {
        package_name: name.to_string(),
        current_version: cur.to_string(),
        available_version: new.to_string(),
        source_id: source,
        size: Default::default(),
    }
}

fn scan_with(updates: Vec<PendingUpdate>) -> ScanResult {
    ScanResult {
        schema_version: SCHEMA_VERSION,
        scanned_at: Utc::now(),
        sources: vec![
            Source {
                id: SourceId::pacman(),
                kind: SourceKind::Pacman,
                available: true,
                last_scanned: Some(Utc::now()),
                accurate_updates: true,
                scan_error: None,
            },
            Source {
                id: SourceId::flatpak(),
                kind: SourceKind::Flatpak,
                available: true,
                last_scanned: Some(Utc::now()),
                accurate_updates: true,
                scan_error: None,
            },
            // A configured source that cannot run: no helper on PATH.
            Source {
                id: SourceId::aur(),
                kind: SourceKind::Aur,
                available: false,
                last_scanned: None,
                accurate_updates: true,
                scan_error: None,
            },
        ],
        packages: vec![pkg("a", SourceId::pacman())],
        updates,
        cached_archives: None,
        pacman_estimate: None,
        npm_prefix: None,
        aur_only: Default::default(),
        services_checked: false,
        pacfiles_checked: false,
        cache_sizes: CacheSizes {
            paccache: "paccache -rk3".into(),
            ..CacheSizes::default()
        },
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

fn flatten(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            if let Some(cell) = buf.cell((x, y)) {
                out.push_str(cell.symbol());
            }
        }
        out.push('\n');
    }
    out
}

fn render(app: &App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| {
            let _ = draw(frame, app);
        })
        .unwrap();
    flatten(terminal.backend().buffer())
}

#[test]
fn the_selected_source_runs_into_its_updates_with_their_sizes() {
    let mut known = upd("firefox", "1.0", "2.0", SourceId::pacman());
    known.size = crate::model::UpdateSize {
        download: Some(80 << 20),
        net: Some(-(3 << 20)),
    };
    let unsaid = upd("bash", "1.0", "2.0", SourceId::pacman());
    let other = upd("a.b.C", "1", "2", SourceId::flatpak());
    let mut app = App::new(
        scan_with(vec![known, unsaid, other]),
        Theme::dark(),
        AppOptions::test(),
    );
    let screen = render(&app, 140, 40);
    let line = |what: &str| {
        screen
            .lines()
            .find(|l| l.contains(what))
            .map(str::to_owned)
            .unwrap_or_default()
    };
    assert!(line(" Sources ").contains(" Updates "), "{screen}");
    assert!(!screen.contains("Pending"), "{screen}");
    assert!(line("Download").contains("Net change"), "{screen}");
    assert!(line("firefox").contains("80.00 MiB     -3.00 MiB"));
    assert!(!line("bash").contains("MiB"), "unknown is blank");
    assert!(line("] pacman").contains("━▶"), "{screen}");
    assert_eq!(screen.matches("━▶").count(), 1);

    // No reported sizes, no size columns.
    app.on_next();
    let next = render(&app, 140, 40);
    assert!(!next.contains("Download") && !next.contains("Net change"));
    let row = next.lines().find(|l| l.contains("━▶")).unwrap_or_default();
    assert!(!row.contains("] pacman"), "the link follows the cursor");
}

#[test]
fn a_lone_updates_pane_names_its_source() {
    let ups = vec![upd("firefox", "1.0", "2.0", SourceId::pacman())];
    let mut app = App::new(scan_with(ups), Theme::dark(), AppOptions::test());
    app.focus_right();
    let screen = render(&app, 70, 20);
    assert!(screen.contains(" pacman updates "), "{screen}");
    assert!(!screen.contains("━▶"), "nothing to link to");
}

#[test]
fn theme_preview_paints_the_whole_screen_and_cannot_confirm_a_plan() {
    let theme = Theme::resolve(crate::config::ColorTheme::Named("everforest"), false);
    let mut app = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        theme,
        AppOptions::test(),
    );
    app.armed = Some(app.update_plan());
    app.picker = Some(crate::tui::theme::Picker::open(
        &app.theme,
        true,
        app.theme.choice,
    ));
    for (w, h) in [(40, 10), (80, 24), (150, 40)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let result = term
            .draw(|frame| assert!(draw(frame, &app).is_none()))
            .unwrap();
        let buf = result.buffer;
        assert!(
            buf.content
                .iter()
                .all(|cell| Some(cell.bg) == app.theme.primary.bg
                    || Some(cell.bg) == app.theme.selected.bg)
        );
        assert!(flatten(buf).contains("everforest"));
    }
}

#[test]
fn no_rows_has_one_empty_message_and_no_update_hint() {
    let mut scan = scan_with(vec![]);
    scan.packages.clear();
    let app = App::new(scan, Theme::none(), AppOptions::test());
    let text = render(&app, 80, 24);
    assert!(
        text.contains("No package sources to show.")
            && text.contains("r refresh")
            && !text.contains("u update"),
        "{text}"
    );
}

#[test]
fn source_table_is_visible_and_toggle_updates_scope() {
    let mut app = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        Theme::none(),
        AppOptions::test(),
    );
    let home = render(&app, 80, 24);
    assert!(
        home.contains("Status") && home.contains("1 update") && home.contains("[x] pacman"),
        "{home}"
    );
    app.toggle_selected();
    assert!(source_row(&render(&app, 80, 24), "pacman").contains("[ ] pacman"));
}

#[test]
fn arrows_cycle_both_ways_without_losing_the_source() {
    let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
    app.on_next();
    let selected = app.selected();
    for (right, panes) in [
        (
            true,
            [DashPane::Updates, DashPane::Attention, DashPane::Sources],
        ),
        (
            false,
            [DashPane::Attention, DashPane::Updates, DashPane::Sources],
        ),
    ] {
        for pane in panes {
            if right {
                app.focus_right()
            } else {
                app.focus_left()
            }
            assert_eq!(app.dash_focus(), pane);
            assert_eq!(app.selected(), selected);
            let page = render(&app, 60, 20);
            assert!(
                page.contains(match pane {
                    DashPane::Sources => "[Sources]",
                    DashPane::Updates => "[pacman",
                    DashPane::Attention => "[Attention]",
                }),
                "{page}"
            );
        }
    }
}

#[test]
fn package_arrows_focus_preview_without_arming_removal() {
    let mut app = pkg_app();
    app.focus_right();
    assert!(render(&app, 80, 24).contains("[Why]"));
    assert!(app.why_scroll.is_none());
    app.focus_left();
    assert!(render(&app, 80, 24).contains("[Packages]"));
}

#[test]
fn dashboard_renders_with_an_update_hint() {
    let app = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        Theme::none(),
        AppOptions::test(),
    );
    let text = render(&app, 70, 14);
    assert!(text.contains("paclens"));
    assert!(text.contains("Inst."));
    assert!(text.contains("u update"), "footer hint missing:\n{text}");
    assert!(text.contains("enter open"), "footer hint missing:\n{text}");
}

// --- key-hint wrapping ---

/// Columns a wrapped row actually occupies once `keys_line` draws it.
fn row_width(row: &[KeyHint<'_>]) -> usize {
    row.iter().map(|&h| hint_width(h)).sum::<usize>() + HINT_SEP * row.len().saturating_sub(1)
}

fn ranked() -> [(u8, KeyHint<'static>); 9] {
    dashboard_hints("^v<>")
}

#[test]
fn wrapped_rows_never_exceed_the_width() {
    let r = ranked();
    let hints: Vec<KeyHint<'_>> = r.iter().map(|&(_, h)| h).collect();
    for width in 10..=120 {
        for row in wrap_hints(&hints, width) {
            assert!(
                row_width(&row) <= width,
                "row {row:?} is {} wide at width {width}",
                row_width(&row)
            );
        }
    }
}

#[test]
fn fit_hints_respects_max_rows_at_every_width() {
    let r = ranked();
    for width in 6..=140 {
        for max_rows in 1..=4 {
            let rows = fit_hints(&r, width, max_rows);
            assert!(
                rows.len() <= max_rows,
                "{} rows at width {width}, max {max_rows}",
                rows.len()
            );
            for row in &rows {
                assert!(row_width(row) <= width, "clipped at width {width}: {row:?}");
            }
        }
    }
}

#[test]
fn the_update_key_survives_every_width_that_can_show_anything() {
    let r = ranked();
    for width in 12..=140 {
        let rows = fit_hints(&r, width, 1);
        let shown: Vec<&str> = rows.iter().flatten().map(|&(k, _)| k).collect();
        assert!(
            shown.contains(&"u"),
            "the update key dropped at width {width}: {shown:?}"
        );
    }
}

#[test]
fn the_theme_hint_drops_before_quit_and_update() {
    let r = ranked();
    // One narrow row: only the highest-priority hints can survive.
    let rows = fit_hints(&r, 26, 1);
    let shown: Vec<&str> = rows.iter().flatten().map(|&(k, _)| k).collect();
    assert!(
        !shown.contains(&"T"),
        "theme should have dropped: {shown:?}"
    );
    assert!(shown.contains(&"u"), "{shown:?}");
}

#[test]
fn a_wide_pane_shows_every_hint() {
    let r = ranked();
    let rows = fit_hints(&r, 64, 3);
    let shown: Vec<&str> = rows.iter().flatten().map(|&(k, _)| k).collect();
    assert_eq!(shown.len(), r.len(), "not all hints shown: {shown:?}");
}

#[test]
fn hints_keep_their_display_order_as_they_drop() {
    let r = ranked();
    let order: Vec<&str> = r.iter().map(|&(_, (k, _))| k).collect();
    for width in 12..=120 {
        let rows = fit_hints(&r, width, 3);
        let shown: Vec<&str> = rows.iter().flatten().map(|&(k, _)| k).collect();
        let mut expected = order.clone();
        expected.retain(|k| shown.contains(k));
        assert_eq!(shown, expected, "order scrambled at width {width}");
    }
}

#[test]
fn dashboard_key_rows_fit_the_width_they_are_given() {
    // Both glyph sets: the unicode arrows and their ASCII fallbacks are
    // the same column count, so neither may overflow where the other fits.
    for theme in [Theme::none(), Theme::dark()] {
        for width in 8..=140 {
            for max_rows in 1..=3 {
                let rows = dashboard_key_rows(&theme, width, max_rows);
                assert!(rows.len() <= max_rows, "too many rows at {width}");
                for line in &rows {
                    assert!(
                        line.width() <= width,
                        "line {} wide at width {width}: {line:?}",
                        line.width()
                    );
                }
            }
        }
    }
}

// --- dashboard ---
#[test]
fn dashboard_shows_scope_changes_findings_and_keys() {
    let app = App::new(
        scan_with(vec![
            upd("linux", "6.9.1", "6.9.2", SourceId::pacman()),
            upd("firefox", "127.0", "127.0.1", SourceId::pacman()),
        ]),
        Theme::none(),
        AppOptions::test(),
    );
    let text = render(&app, 96, 24);
    for pane in ["Sources", "1-2 of 2", "Attention", "? keys"] {
        assert!(text.contains(pane), "pane {pane} missing:\n{text}");
    }
    // A healthy machine: no column of zeros, one line saying so.
    assert!(text.contains("| nothing "), "{text}");
    assert!(!text.contains("orphans"), "{text}");
    // Grouped preview with version transitions.
    assert!(text.contains("6.9.1 -> 6.9.2"), "preview missing:\n{text}");
    assert!(text.contains("q quit"), "keys missing:\n{text}");
}

#[test]
fn question_mark_lists_every_key_the_footer_dropped() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.toggle_help();
    let text = render(&app, 76, 24);
    assert!(!text.contains("↑"));
    for row in [
        "remove verified source",
        "h/l       switch pane",
        "show or hide details",
        "/         search and install",
        "n         next finding",
        "switch pane",
        "o         overlaps",
        "c         cleanup",
        "H         history",
        "L         update log",
        "u         commands, again to run",
    ] {
        assert!(text.contains(row), "{row} missing:\n{text}");
    }
    app.toggle_help();
    assert!(!render(&app, 96, 40).contains("any key closes"));
}

#[test]
fn attention_takes_the_rows_it_needs_and_sources_the_rest() {
    let mut scan = scan_with(Vec::new());
    scan.packages.push(pkg("org.app", SourceId::flatpak()));
    scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(1_000_000);
    let app = App::new(scan, Theme::none(), AppOptions::test());
    let area = Rect::new(0, 0, 160, 49);
    let [sources, attention, updates, _] = dash_panes(area, &app, false);
    let lines = attention_lines(&app, attention.width - 4).len() as u16;
    assert_eq!(attention.height, lines + 2);
    assert_eq!(sources.height + attention.height, updates.height);
    assert!(sources.height > attention.height);
    assert_eq!(attention_limit(area, &app), 0, "nothing to scroll");
    let text = render(&app, 160, 49);
    let at = |what: &str| text.lines().position(|l| l.contains(what)).unwrap();
    assert_eq!(at("[x] pacman"), at("Inst.") + 1, "no gaps:\n{text}");
    assert_eq!(at("[x] flatpak"), at("[x] pacman") + 1, "no gaps:\n{text}");
    assert_eq!(dash_panes(area, &app, true)[1].height, 9, "seven phases");
}

#[test]
fn the_big_title_needs_a_tall_window_and_colour() {
    let mut app = App::new(scan_with(Vec::new()), Theme::dark(), AppOptions::test());
    assert!(render(&app, 100, 30).contains(WORDMARK[1]));
    assert!(render(&app, 100, 29).contains("paclens   up to date"));
    assert!(render(&app, 77, 30).contains("paclens   up to date"));
    app.theme = Theme::none();
    assert!(render(&app, 100, 30).contains("paclens   up to date"));
}

#[test]
fn only_an_old_scan_says_when_it_ran() {
    let mut scan = scan_with(Vec::new());
    scan.scanned_at = Utc::now() - chrono::TimeDelta::minutes(59);
    let app = App::new(scan.clone(), Theme::none(), AppOptions::test());
    assert!(!render(&app, 96, 24).contains("scanned"));
    scan.scanned_at = Utc::now() - chrono::TimeDelta::hours(3);
    let app = App::new(scan, Theme::none(), AppOptions::test());
    assert!(render(&app, 96, 24).contains("scanned"));
}

#[test]
fn updates_pane_scrolls_the_full_list() {
    let ups: Vec<PendingUpdate> = (0..30)
        .map(|i| upd(&format!("pkg{i:02}"), "1", "2", SourceId::pacman()))
        .collect();
    let mut app = App::new(scan_with(ups), Theme::none(), AppOptions::test());
    let text = render(&app, 96, 24);
    assert!(
        text.contains(" Updates ") && text.contains(" of 30 "),
        "{text}"
    );
    assert!(text.contains("pkg00"), "{text}");
    assert!(!text.contains("pkg29"), "everything fit?!\n{text}");
    assert!(text.contains("1-19 of 30"), "range missing:\n{text}");

    // Focus the pane and scroll: later rows come into view.
    app.focus_updates();
    for _ in 0..30 {
        app.on_next();
    }
    let text = render(&app, 96, 24);
    assert!(!text.contains("pkg00"), "did not scroll:\n{text}");
    assert!(text.contains("pkg29"), "end not reachable:\n{text}");
    assert!(text.contains("-30 of 30"), "range did not follow:\n{text}");
}

#[test]
fn updates_pane_follows_the_selected_source() {
    let mut app = App::new(
        {
            let mut scan = scan_with(vec![
                upd("linux", "6.9.1", "6.9.2", SourceId::pacman()),
                upd("org.x.App", "1.0", "1.1", SourceId::flatpak()),
            ]);
            scan.packages.push(pkg("foreign", SourceId::aur()));
            scan
        },
        Theme::none(),
        AppOptions::test(),
    );
    // Row 0 = pacman: only its update shows.
    let screen = render(&app, 96, 24);
    let text = &screen[screen.find(" Updates ").unwrap()..];
    assert!(text.contains("linux"), "{text}");
    assert!(!text.contains("org.x.App"), "other source leaked:\n{text}");

    // Row 1 = flatpak: swaps over.
    app.on_next();
    let screen = render(&app, 96, 24);
    let text = &screen[screen.find(" Updates ").unwrap()..];
    assert!(text.contains("org.x.App"), "{text}");
    assert!(!text.contains("linux"), "{text}");

    // Row 2 = aur: unavailable, nothing pending for it.
    app.on_next();
    let screen = render(&app, 96, 24);
    let text = &screen[screen.find(" Updates ").unwrap()..];
    assert!(
        text.contains("aur unavailable"),
        "unavailable source must be labelled:\n{text}"
    );
    assert!(!text.contains("org.x.App"), "{text}");
}

#[test]
fn switching_sources_resets_the_updates_scroll() {
    let ups: Vec<PendingUpdate> = (0..30)
        .map(|i| upd(&format!("pkg{i:02}"), "1", "2", SourceId::pacman()))
        .collect();
    let mut app = App::new(scan_with(ups), Theme::none(), AppOptions::test());
    app.focus_updates();
    for _ in 0..10 {
        app.on_next();
    }
    assert_eq!(app.updates_scroll(), 10);
    app.focus_sources();
    app.on_next(); // different source selected
    assert_eq!(app.updates_scroll(), 0, "stale scroll survived");
}

#[test]
fn package_list_renders_sort_headers_and_chip() {
    let mut s = scan_with(vec![upd("glibc", "2.39", "2.40", SourceId::pacman())]);
    s.packages = vec![
        rich_pkg("glibc", InstallReason::Dependency, Some(50_000_000), &[]),
        rich_pkg("bash", InstallReason::Explicit, None, &[]),
    ];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    app.cycle_sort(); // size (the default) → updates
    let text = render(&app, 140, 22);
    assert!(text.contains("by updates"), "chip missing:\n{text}");
    assert!(
        text.contains("Pending updates (1)"),
        "header missing:\n{text}"
    );
    assert!(text.contains("Up to date (1)"), "{text}");
    assert!(text.contains("s sort"), "footer missing:\n{text}");

    app.cycle_sort(); // reason
    let text = render(&app, 140, 22);
    assert!(text.contains("by reason"), "{text}");
    assert!(text.contains("Explicit (1)"), "{text}");
    assert!(text.contains("Dependencies (1)"), "{text}");
}

#[test]
fn package_list_scrolls_with_a_margin_not_pinned_to_the_bottom() {
    let mut s = scan_with(Vec::new());
    s.packages = (0..60)
        .map(|i| rich_pkg(&format!("pkg{i:02}"), InstallReason::Explicit, None, &[]))
        .collect();
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    app.set_pkg_viewport(pkg_body_rows(&app, Rect::new(0, 0, 96, 21))); // 14 body rows
    app.pkg_move(30);
    let text = render(&app, 96, 21);
    // Cursor row 30 sits 4 rows above the bottom: 31..=34 still visible.
    assert!(text.contains("pkg30"), "{text}");
    assert!(text.contains("pkg34"), "margin rows missing:\n{text}");
    assert!(!text.contains("pkg35"), "{text}");

    // Reverse: the cursor walks up through the view before it scrolls,
    // so the same window still shows (top row unchanged).
    app.pkg_move(-5);
    let text = render(&app, 96, 21);
    assert!(text.contains("pkg21"), "window moved too early:\n{text}");
    assert!(text.contains("pkg34"), "{text}");
}

#[test]
fn dashboard_arrows_follow_the_focused_pane() {
    let ups: Vec<PendingUpdate> = (0..5)
        .map(|i| upd(&format!("pkg{i}"), "1", "2", SourceId::pacman()))
        .collect();
    let mut scan = scan_with(ups);
    scan.packages.push(pkg("org.app", SourceId::flatpak()));
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    // Sources focus: ↓ moves the cursor, scroll stays.
    app.on_next();
    assert_eq!(app.selected(), Some(1));
    assert_eq!(app.updates_scroll(), 0);
    app.on_prev(); // back to pacman — the pane shows its 5 updates
    assert_eq!(app.selected(), Some(0));
    // Updates focus: ↓ scrolls, cursor stays.
    app.focus_updates();
    app.on_next();
    assert_eq!(app.selected(), Some(0));
    assert_eq!(app.updates_scroll(), 1);
    app.on_prev();
    app.on_prev(); // clamped at 0
    assert_eq!(app.updates_scroll(), 0);
    // Back to sources.
    app.focus_sources();
    app.on_next();
    assert_eq!(app.selected(), Some(1));
}

fn cached_brew_scan(ups: Vec<PendingUpdate>) -> ScanResult {
    let mut s = scan_with(ups);
    s.packages.push(pkg("bat", SourceId::brew()));
    s.sources.push(Source {
        id: SourceId::brew(),
        kind: SourceKind::Brew,
        available: true,
        last_scanned: Some(s.scanned_at),
        accurate_updates: false,
        scan_error: None,
    });
    s
}

/// A cached brew index is a floor on the dashboard too (#17): never
/// "up to date", and the pacman-contrib hint stays pacman's.
#[test]
fn a_cached_brew_index_reads_as_a_floor() {
    let app = App::new(
        cached_brew_scan(Vec::new()),
        Theme::none(),
        AppOptions::test(),
    );
    let text = render(&app, 120, 30);
    assert!(text.contains("no known updates"), "{text}");
    assert!(!text.contains("up to date"), "{text}");
    assert!(!text.contains("pacman-contrib"), "{text}");
    let brew = app
        .rows()
        .into_iter()
        .find(|r| r.id == "brew")
        .expect("brew row");
    assert!(brew.floor);
}

/// The `+` is part of the cell's width: `100+` must not clip to `00+`.
#[test]
fn a_floor_count_is_never_clipped() {
    let ups: Vec<_> = (0..100)
        .map(|i| upd(&format!("f{i}"), "1", "2", SourceId::brew()))
        .collect();
    let app = App::new(cached_brew_scan(ups), Theme::none(), AppOptions::test());
    for (w, h) in [(80, 24), (120, 30)] {
        let text = render(&app, w, h);
        // The table row, not the summary line, which says `100+` too.
        let row = text
            .lines()
            .find(|l| l.contains("brew") && !l.contains("cached index"))
            .unwrap_or_else(|| panic!("no brew row at {w}x{h}:\n{text}"));
        assert!(row.contains("100+"), "{w}x{h}: {row:?}");
    }
}

/// The selected source's note sits above the findings, so the short
/// 80x24 pane still says what the `+` means (#17).
#[test]
fn the_brew_note_survives_a_short_pane() {
    let ups = vec![upd("linux", "1", "2", SourceId::pacman())];
    let mut app = App::new(cached_brew_scan(ups), Theme::none(), AppOptions::test());
    for _ in 0..app.rows().len() {
        if app.dash_source().is_some_and(|s| s.id == SourceId::brew()) {
            break;
        }
        app.on_next();
    }
    let text = render(&app, 80, 24);
    assert!(text.contains("cached index; run brew update"), "{text}");
}

#[test]
fn a_cached_brew_with_nothing_pending_does_not_say_up_to_date() {
    // pacman has one, so the pane shows brew's own line, not the total.
    let ups = vec![upd("linux", "1", "2", SourceId::pacman())];
    let mut app = App::new(cached_brew_scan(ups), Theme::none(), AppOptions::test());
    for _ in 0..app.rows().len() {
        if app.dash_source().is_some_and(|s| s.id == SourceId::brew()) {
            break;
        }
        app.on_next();
    }
    let text = render(&app, 120, 30);
    assert!(text.contains("No known updates"), "{text}");
}

#[test]
fn stale_counts_hint_appears_only_on_the_qu_fallback() {
    let mut s = scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]);
    s.sources[0].accurate_updates = false;
    let app = App::new(s, Theme::none(), AppOptions::test());
    let text = render(&app, 96, 24);
    assert!(
        text.contains("stale? install pacman-contrib"),
        "hint missing:\n{text}"
    );

    let accurate = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        Theme::none(),
        AppOptions::test(),
    );
    let text = render(&accurate, 96, 24);
    assert!(!text.contains("pacman-contrib"), "{text}");
}

#[test]
fn small_terminal_falls_back_to_the_flat_dashboard() {
    let app = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        Theme::none(),
        AppOptions::test(),
    );
    let text = render(&app, 50, 12);
    assert!(
        !text.contains("pacman cache"),
        "quadrants leaked in:\n{text}"
    );
    assert!(text.contains("Inst."), "{text}");
    assert!(text.contains("1 update"), "{text}");
}

#[test]
fn dashboard_shows_a_scanning_indicator_instead_of_the_scan_age() {
    let mut app = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        Theme::none(),
        AppOptions::test(),
    );
    app.set_scanning(true);
    let text = render(&app, 70, 14);
    assert!(
        text.contains("checking for updates"),
        "indicator missing:\n{text}"
    );
    assert!(!text.contains("scanned "), "stale age shown:\n{text}");
}

#[test]
fn dashboard_sources_table_carries_the_toggles() {
    let mut app = App::new(
        {
            let mut scan = scan_with(vec![upd("linux", "6.9.1", "6.9.2", SourceId::pacman())]);
            scan.packages.push(pkg("org.app", SourceId::flatpak()));
            scan
        },
        Theme::none(),
        AppOptions::test(),
    );
    let text = render(&app, 96, 24);
    // Every source with an update path toggles, clean or not.
    assert!(text.contains("[x] pacman"), "toggle missing:\n{text}");
    assert!(text.contains("[x] flatpak"), "toggle missing:\n{text}");
    assert!(text.contains("space toggle"), "footer missing:\n{text}");
    assert!(text.contains("u update"), "{text}");
    assert!(text.contains("enter open"), "{text}");

    app.toggle_selected(); // pacman off
    let text = render(&app, 96, 24);
    assert!(
        text.contains("[ ] pacman"),
        "untoggled box missing:\n{text}"
    );
}

#[test]
fn dashboard_previews_every_flatpak_installation_before_update() {
    use crate::model::FlatpakScope;
    let mut scan = scan_with(vec![]);
    for root in ["user", "system", "office"] {
        let mut p = pkg("org.test", SourceId::flatpak());
        p.scope = Some(if root == "user" {
            FlatpakScope::User
        } else {
            FlatpakScope::System
        });
        p.installation = Some(root.into());
        scan.packages.push(p);
    }
    let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
    let text = render(&app, 80, 24);
    assert!(!text.contains("sudo"), "only after u: {text}");
    app.armed = Some(app.update_plan());
    let text = render(&app, 80, 24);
    for line in [
        "root  sudo -v (authenticate)",
        "user  flatpak update --user --noninteractive",
        "root  sudo flatpak update --system --noninteractive",
        "root  sudo flatpak update --installation=office --noninteractive",
        "u run  any other key cancels",
        "Review update",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }
    assert!(text.contains("sudo -n -v every 60s"), "{text}");
    assert!(!text.contains("sudo -k"), "nothing follows: {text}");
    app.on_next();
    app.toggle_selected();
    assert!(
        !render(&app, 80, 24).contains("u run"),
        "another plan has to be shown again"
    );
    app.armed = Some(app.update_plan());
    assert!(!render(&app, 80, 24).contains("flatpak update"));
    let mut app = App::new(
        scan.clone(),
        Theme::none(),
        AppOptions {
            privilege_tool: None,
            ..AppOptions::test()
        },
    );
    app.armed = Some(app.update_plan());
    assert!(
        render(&app, 80, 24)
            .contains("skip (no privilege tool) flatpak update --installation=office")
    );
    assert!(!render(&app, 80, 24).contains("sudo -v"));
    for name in ["work", "games"] {
        let mut extra = scan.packages.last().unwrap().clone();
        extra.installation = Some(name.into());
        scan.packages.push(extra);
    }
    for (id, kind) in [
        (SourceId::cargo(), SourceKind::Cargo),
        (SourceId::uv(), SourceKind::Uv),
        (SourceId::brew(), SourceKind::Brew),
        (SourceId::rustup(), SourceKind::Rustup),
        (SourceId::pipx(), SourceKind::Pipx),
        (SourceId::gobin(), SourceKind::GoBin),
    ] {
        scan.packages.push(pkg("tool", id.clone()));
        scan.sources.push(Source {
            id,
            kind,
            ..scan.sources[0].clone()
        });
    }
    let mut config = crate::config::Config::default();
    config.update.sudo_loop = true;
    config.update.sudo_loop_interval = 90;
    let mut app = App::new(
        scan,
        Theme::none(),
        AppOptions::from_config(&config, Some("sudo")),
    );
    app.armed = Some(app.update_plan());
    let snapshot = |w, h| {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut shown = None;
        term.draw(|f| shown = draw(f, &app)).unwrap();
        (shown, flatten(term.backend().buffer()))
    };
    let (shown, text) = snapshot(80, 24);
    let plan = shown.expect("all commands fit");
    assert_eq!(plan, app.update_plan());
    assert_eq!(plan.steps.len(), 12);
    // The ASCII panel leaves 76 columns between its padded borders.
    // Compare every row, including continuations, in execution order.
    let mut rows = text
        .lines()
        .rev()
        .skip_while(|row| !row.contains("any other key"))
        .skip(1)
        .skip_while(|row| row[2..78].trim().is_empty());
    for step in plan.steps.iter().rev() {
        let command = crate::format::display_command(&crate::executor::effective_command(
            step,
            app.privilege_tool(),
        ));
        let label = if step.privileged { "root" } else { "user" };
        let line = format!("{label}  {command}");
        for chunk in line.as_bytes().chunks(76).rev() {
            let row = rows.next().unwrap();
            assert_eq!(
                row[2..78].trim_end(),
                std::str::from_utf8(chunk).unwrap().trim_end(),
                "{text}"
            );
        }
    }
    assert_eq!(
        rows.next().unwrap()[2..78].trim_end(),
        "root  sudo -v (authenticate)  sudo -n -v every 90s  sudo -k after flatpak"
    );
    assert!(text.contains("sh -c 'd=$(go env GOBIN)"));
    let (shown, text) = snapshot(80, 21);
    assert!(shown.is_none() && text.contains("u blocked"), "{text}");
    assert!(!text.contains(" &"));
    config.update.parallel = true;
    let options = AppOptions::from_config(&config, Some("sudo"));
    let mut app = App::new(app.scan().clone(), Theme::none(), options);
    app.armed = Some(app.update_plan());
    let text = render(&app, 120, 40);
    assert!(text.contains("user  cargo install-update -a &"), "{text}");
    assert!(!text.contains("pacman -Syu &"), "{text}");
}
#[test]
fn paru_holds_survive_retry_and_only_settled_scans_prune_them() {
    use crate::executor::{ExecutionReport, StepReport, StepStatus};
    let mut scan = scan_with(vec![]);
    scan.sources[2].available = true;
    scan.sources[2].last_scanned = Some(Utc::now());
    for name in ["a-bin", "b-bin"] {
        let mut p = pkg(name, SourceId::aur());
        p.foreign = true;
        scan.packages.push(p);
        scan.aur_only.insert(name.into());
    }
    let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
    select_aur(&mut app);
    let original = app.update_plan();
    app.open_packages();
    app.toggle_hold();
    let text = render(&app, 80, 24);
    for phrase in ["[held]", "1 held", "can break when its libraries change"] {
        assert!(text.contains(phrase), "{text}");
    }
    app.toggle_hold();
    assert_eq!(app.update_plan(), original);
    app.toggle_hold();
    app.on_next();
    app.toggle_hold();
    app.back_packages();
    app.armed = Some(app.update_plan());
    let text = render(&app, 80, 24);
    assert!(
        text.contains("aur 2 held") && text.contains("paru -Syu --ignore a-bin,b-bin"),
        "{text}"
    );
    assert_eq!(app.update_plan().steps[0], original.steps[0]);
    app.toggle_selected();
    assert!(
        !app.update_plan()
            .steps
            .iter()
            .any(|s| s.source_id == SourceId::aur())
    );
    app.toggle_selected();
    app.finish_update(
        &ExecutionReport {
            steps: vec![StepReport {
                label: "aur".into(),
                source_id: SourceId::aur(),
                targets: 1,
                status: StepStatus::Failed {
                    detail: "exit 1".into(),
                },
            }],
            log_path: Default::default(),
        },
        &Default::default(),
    );
    let mut partial = scan.clone();
    partial.packages.clear();
    partial.aur_only.clear();
    partial.sources[2].last_scanned = None;
    app.replace_scan_partial(partial);
    app.replace_scan(scan.clone());
    assert_eq!(
        app.update_plan().steps[0].command,
        ["paru", "-Syu", "--ignore", "a-bin,b-bin"]
    );
    scan.packages.retain(|p| p.name != "a-bin");
    app.replace_scan(scan.clone());
    assert_eq!(
        app.update_plan().steps[0].command,
        ["paru", "-Syu", "--ignore", "b-bin"]
    );
    let mut interrupted = App::new(scan.clone(), Theme::none(), AppOptions::test());
    select_aur(&mut interrupted);
    interrupted.open_packages();
    interrupted.toggle_hold();
    interrupted.fail_scan();
    assert!(!interrupted.is_enabled(&SourceId::aur()));
    assert!(interrupted.aur_holds.is_empty());
    scan.aur_only.clear();
    app.replace_scan(scan);
    assert!(!app.is_enabled(&SourceId::aur()));
    app.clear_flash();
    assert!(render(&app, 80, 24).contains("hold no longer verified: b-bin"));
    select_aur(&mut app);
    app.toggle_selected();
    assert!(app.aur_notice.is_none());
    assert_eq!(app.update_plan().steps[0].command, ["paru", "-Syu"]);
}

#[test]
fn reclassified_holds_disable_aur_until_explicit_toggle() {
    let unverified = Some("hold no longer verified: held-bin");
    // (package gone, inventory failed, only -Qo failed, repo version, notice)
    for (gone, unread, unowned, repo, notice) in [
        (true, false, false, None, None),
        (true, false, true, None, None),
        (true, true, false, None, unverified),
        (false, true, false, Some("2"), unverified),
        (false, false, false, None, unverified),
        (
            false,
            false,
            false,
            Some("2"),
            Some("now in extra, pacman manages it: held-bin"),
        ),
    ] {
        let mut scan = scan_with(vec![]);
        scan.sources[2].available = true;
        let mut p = pkg("held-bin", SourceId::aur());
        p.foreign = true;
        scan.packages.push(p);
        scan.aur_only.insert("held-bin".into());
        let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
        select_aur(&mut app);
        app.open_packages();
        app.toggle_hold();
        app.back_packages();
        if gone {
            scan.packages.pop();
        } else {
            let p = scan.packages.last_mut().unwrap();
            p.source_id = SourceId::pacman();
            p.repo_version = repo.map(|v| ("extra".into(), v.to_owned()));
        }
        if unread || unowned {
            scan.overlap_failures.insert(SourceId::pacman());
        }
        if unread {
            let pacman = scan.sources.iter_mut().find(|s| s.id == SourceId::pacman());
            pacman.unwrap().scan_error = Some("pacman -Qi failed".into());
        }
        app.replace_scan(scan.clone());
        app.clear_flash();
        app.replace_scan(scan);
        assert_eq!(app.is_enabled(&SourceId::aur()), notice.is_none());
        let text = render(&app, 80, 24);
        assert_eq!(text.contains("AUR off"), notice.is_some());
        assert!(notice.is_none_or(|n| text.contains(n)), "{text}");
    }
}

#[test]
fn auto_settings_show_every_value_even_on_the_smallest_screen() {
    use crate::tui::input::AutoKey;
    let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
    assert!(render(&app, 80, 24).contains("a auto"), "in the footer");
    app.open_auto();
    app.auto_key(AutoKey::Restarts);
    app.auto_key(AutoKey::Parallel);
    for (w, h) in [(80, 24), (40, 10)] {
        let text = render(&app, w, h);
        for row in [
            "a  full auto         off",
            "p  parallel          on",
            "r  restart services  auto",
            "s  one password      on",
            "n  reboot notice     on",
            "c  cleanup           on",
            "w save  esc close",
        ] {
            assert!(text.contains(row), "{row}: {text}");
        }
    }
    app.set_flash("saved");
    assert!(render(&app, 80, 24).contains("saved"));
}

/// The warning fits the smallest supported screen, and the marker stays.
#[test]
fn full_auto_warns_first_and_stays_visible() {
    let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
    assert!(!render(&app, 80, 24).contains("full auto on"));
    app.toggle_auto();
    let text = render(&app, 80, 24);
    for part in ["Turn on full auto?", "sudo stays unlocked", "y turn on"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(auto_warning_fits(Rect::new(0, 0, 70, 18)));
    assert!(render(&app, 70, 18).contains("y turn on"), "all of it");
    for (w, h) in [(69, 24), (80, 17)] {
        assert!(!auto_warning_fits(Rect::new(0, 0, w, h)));
        assert!(render(&app, w, h).contains("at least 70x18"));
    }
    app.answer_auto_warning(true);
    for (w, h) in [(80, 24), (140, 40), (40, 10), (39, 10)] {
        assert!(render(&app, w, h).contains("full auto on"));
    }
    type Open = fn(&mut App);
    let screens: [(&str, Open); 7] = [
        ("packages", App::open_packages),
        ("overlaps", App::open_overlaps),
        ("storage", App::open_storage),
        ("cleanup", App::open_cleanup),
        ("history", App::open_history),
        ("log", |a| a.open_log("x".into())),
        ("console", |a| {
            a.start_exec(20, 76, crate::tui::app::ExecKind::Update)
        }),
    ];
    for (name, open) in screens {
        open(&mut app);
        let text = render(&app, 80, 24);
        assert!(text.contains("full auto on"), "{name}: {text}");
    }
    app.leave_prompt();
    let text = render(&app, 40, 10);
    assert!(text.contains("[waiting for you]") && text.contains("full auto on"));
}

#[test]
fn dispatch_rechecks_local_repos_for_held_names() {
    use crate::providers::test_support::MockRunner;
    let mut scan = scan_with(vec![]);
    scan.sources[2].available = true;
    let mut p = pkg("held-bin", SourceId::aur());
    p.foreign = true;
    scan.packages.push(p);
    scan.aur_only.insert("held-bin".into());
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    select_aur(&mut app);
    app.open_packages();
    app.toggle_hold();
    let check = |list: &str| {
        crate::tui::check_holds(
            &MockRunner::new().with("pacman -Sl", list, 0),
            &app.update_plan(),
        )
    };
    assert_eq!(check("core bash 5"), Ok(()));
    assert_eq!(
        check("extra held-bin 2").unwrap_err(),
        "Now in a repo - review hold on held-bin"
    );
    assert_eq!(
        check("core bash 5\nbroken").unwrap_err(),
        "Incomplete repo list - review hold on held-bin"
    );
}

#[test]
fn long_paru_hold_list_blocks_an_incomplete_preview() {
    let mut scan = scan_with(vec![]);
    scan.sources[2].available = true;
    for i in 0..30 {
        let name = format!("demo-{i}-{}", "x".repeat(55));
        let mut p = pkg(&name, SourceId::aur());
        p.foreign = true;
        scan.packages.push(p);
        scan.aur_only.insert(name);
    }
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    select_aur(&mut app);
    app.open_packages();
    for _ in 0..30 {
        app.toggle_hold();
        app.on_next();
    }
    app.back_packages();
    app.armed = Some(app.update_plan());
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let mut shown = None;
    term.draw(|frame| shown = draw(frame, &app)).unwrap();
    assert!(shown.is_none() && flatten(term.backend().buffer()).contains("u blocked"));
}

#[test]
fn holds_require_paru_and_literal_foreign_names() {
    use crate::providers::aur::{AurHelper, HelperChoice};
    for (helper, name) in [
        (AurHelper::Yay, "demo"),
        (AurHelper::Pikaur, "demo"),
        (AurHelper::Paru, "a,b"),
        (AurHelper::Paru, "*"),
        (AurHelper::Paru, "--all"),
    ] {
        let mut scan = scan_with(vec![]);
        scan.sources[2].available = true;
        scan.aur_helper = HelperChoice::Detected(helper);
        let mut p = pkg(name, SourceId::aur());
        p.foreign = true;
        scan.packages.push(p);
        scan.aur_only.insert(name.into());
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        select_aur(&mut app);
        app.open_packages();
        app.toggle_hold();
        assert!(app.aur_holds.is_empty());
        if helper != AurHelper::Paru {
            assert!(render(&app, 80, 24).contains("holds need paru"));
        }
    }
}

#[test]
fn the_package_list_shows_a_flash_where_its_keys_were() {
    let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
    app.open_packages();
    let keys = render(&app, 80, 24);
    assert!(keys.contains("sort"), "{keys}");
    app.set_flash("press b again to run: paru -S --rebuild foo");
    let out = render(&app, 80, 24);
    assert!(out.contains("run: paru -S --rebuild foo"), "{out}");
    app.clear_flash();
    assert_eq!(render(&app, 80, 24), keys);
}

#[test]
fn only_an_aur_package_has_a_rebuild_plan() {
    use crate::providers::aur::{AurHelper, HelperChoice};
    let mut scan = scan_with(vec![]);
    scan.sources[2].available = true;
    scan.aur_helper = HelperChoice::Detected(AurHelper::Paru);
    scan.packages.push(pkg("demo-bin", SourceId::aur()));
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.open_packages();
    assert!(app.rebuild_plan().is_none(), "pacman's own packages");
    app.back_packages();
    select_aur(&mut app);
    app.open_packages();
    let plan = app.rebuild_plan().expect("an AUR package");
    assert_eq!(plan.steps[0].command[..3], ["paru", "-S", "--rebuild"]);
}

#[test]
fn a_repo_package_cannot_be_held() {
    let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
    let plan = app.update_plan();
    app.open_packages();
    app.toggle_hold();
    let text = render(&app, 80, 24);
    assert!(text.contains("only AUR packages can be held"), "{text}");
    assert_eq!(app.update_plan(), plan);
}
#[test]
fn manual_prompt_survives_hiding_and_unrelated_style_output() {
    let mut app = App::new(scan_with(vec![]), Theme::none(), AppOptions::test());
    app.start_exec(21, 76, crate::tui::app::ExecKind::Update);
    app.exec_feed(b":: Proceed with installation? [Y/n] ");
    app.check_prompt(std::time::Instant::now() + std::time::Duration::from_secs(1));
    assert!(render(&app, 80, 24).contains("waiting for you: confirm manually"));
    app.hide_exec();
    app.exec_feed(b"\x1b[0m");
    assert!(render(&app, 80, 24).contains("input needed: confirm manually / u open"));
}
#[test]
fn system_pane_shows_what_u_will_run() {
    let mut scan = scan_with(vec![
        upd("linux", "6.9.1", "6.9.2", SourceId::pacman()),
        upd("firefox", "127.0", "127.0.1", SourceId::pacman()),
    ]);
    let mut fp = pkg("org.test", SourceId::flatpak());
    fp.scope = Some(crate::model::FlatpakScope::User);
    scan.packages.push(fp);
    let app = App::new(scan, Theme::none(), AppOptions::test());
    let text = render(&app, 96, 24);
    assert!(
        !text.contains("selected"),
        "all of them is the normal case:\n{text}"
    );

    // A clean machine still runs its tools; only toggling every source
    // off empties the plan.
    let mut off = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    assert!(!off.update_plan().is_empty(), "clean sources still run");
    off.toggle_selected();
    assert!(off.dash_source().is_some());
    let text = render(&off, 96, 24);
    assert!(text.contains("nothing to run"), "{text}");
}

#[test]
fn unknown_new_version_renders_as_a_question_mark() {
    let app = App::new(
        scan_with(vec![upd(
            "org.gnome.Calculator",
            "49.2",
            "",
            SourceId::pacman(),
        )]),
        Theme::none(),
        AppOptions::test(),
    );
    // The updates pane renders the transition with a dim ? for the
    // unknown target version.
    let text = render(&app, 96, 24);
    assert!(text.contains("49.2 -> ?"), "dangling arrow:\n{text}");
}

use crate::executor::{ExecutionReport, StepReport, StepStatus};
use std::path::PathBuf;

fn report() -> ExecutionReport {
    ExecutionReport {
        steps: vec![StepReport {
            label: "flatpak".to_string(),
            source_id: SourceId::flatpak(),
            targets: 2,
            status: StepStatus::Succeeded,
        }],
        log_path: PathBuf::from("/tmp/paclens/2026-06-12.log"),
    }
}

#[test]
fn finished_update_shows_its_outcome_on_the_dashboard() {
    let mut app = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        Theme::none(),
        AppOptions::test(),
    );
    app.finish_update(&report(), &Default::default());
    let text = render(&app, 96, 24);
    assert!(text.contains("paclens"), "{text}");
    assert!(
        text.contains("last run      1 ok"),
        "outcome missing:\n{text}"
    );
}

// --- package list ---
fn rich_pkg(name: &str, reason: InstallReason, size: Option<u64>, depends: &[&str]) -> Package {
    Package {
        install_reason: reason,
        size_bytes: size,
        depends_on: depends.iter().map(|d| d.to_string()).collect(),
        ..pkg(name, SourceId::pacman())
    }
}

fn pkg_scan() -> ScanResult {
    let mut s = scan_with(Vec::new());
    s.packages = vec![
        rich_pkg(
            "firefox",
            InstallReason::Explicit,
            Some(240_000_000),
            &["glibc"],
        ),
        rich_pkg("glibc", InstallReason::Dependency, Some(50_000_000), &[]),
        rich_pkg("bash", InstallReason::Explicit, None, &["glibc"]),
    ];
    s
}

fn pkg_app() -> App {
    let mut app = App::new(pkg_scan(), Theme::none(), AppOptions::test());
    app.open_packages(); // dashboard row 0 = pacman
    app
}

#[test]
fn package_list_renders_columns_rows_and_footer() {
    let text = render(&pkg_app(), 100, 18);
    assert!(text.contains("pacman"), "title missing:\n{text}");
    assert!(text.contains("3 packages"), "count missing:\n{text}");
    for col in ["Name", "Version", "Type", "Size"] {
        assert!(text.contains(col), "column {col} missing:\n{text}");
    }
    // KIND is Flatpak-only (#55) — on pacman it was a column of em dashes.
    assert!(!text.contains("Kind"), "KIND on a pacman list:\n{text}");
    // The description lives in the pane, never in a column (#56).
    assert!(!text.contains("DESCRIPTION"), "description column:\n{text}");
    assert!(text.contains("firefox"), "{text}");
    assert!(text.contains("explicit"), "{text}");
    assert!(text.contains("dependency"), "{text}");
    assert!(text.contains("228.88 MiB"), "size missing:\n{text}");
    // Header summary line.
    assert!(text.contains("2 explicit"), "summary missing:\n{text}");
    assert!(text.contains("276.57 MiB"), "summary missing:\n{text}");
    assert!(text.contains("/ filter"), "footer missing:\n{text}");
    assert!(text.contains("[ ] pane"), "footer missing:\n{text}");
}

#[test]
fn the_table_ends_where_its_columns_do_so_the_pane_gets_the_rest() {
    // Wide: the pane stops at its cap and the table keeps the rest, which
    // goes to NAME rather than sitting dead against the divider.
    let text = render(&pkg_app(), 200, 18);
    let header = text
        .lines()
        .find(|l| l.contains("Name") && l.contains("Size"))
        .expect("header row");
    let divider = header.rfind('|').unwrap_or(0);
    assert!(
        divider >= 200 - PANE_MAX_WIDTH as usize - 6,
        "pane grew past its cap:\n{text}"
    );
    // Modest width: no room for the column, so no dead strip either — the
    // divider follows SIZE.
    let text = render(&pkg_app(), 110, 18);
    let header = text
        .lines()
        .find(|l| l.contains("Name") && l.contains("Size"))
        .expect("header row");
    let size_end = header.find("Size").unwrap_or(0) + "Size".len();
    let gap = header[size_end..]
        .find('|')
        .expect("the pane divider follows the last column");
    assert!(gap <= 2, "dead strip between table and pane:\n{text}");
}

#[test]
fn name_column_takes_what_it_needs_within_its_cap() {
    use PkgRow;
    let scan = pkg_scan();
    let rows: Vec<PkgRow<'_>> = scan.packages.iter().map(PkgRow::Pkg).collect();
    // Short names sit on the floor; the cap never pushes below it.
    assert_eq!(name_column_width(&rows, 40), 12);
    assert_eq!(name_column_width(&rows, 5), 12, "never below the floor");
    // A header sets the floor: "• pending updates (9)" is wider than any
    // of these names.
    let mut with_header = vec![PkgRow::Header("pending updates", 9)];
    with_header.extend(scan.packages.iter().map(PkgRow::Pkg));
    assert_eq!(name_column_width(&with_header, 40), 21);
}

#[test]
fn no_dead_strip_between_table_and_pane_at_any_width() {
    // A long name is what pushes the columns past the point where a
    // DESCRIPTION column still fits — the width in between used to fall
    // between the table and the pane and be drawn by neither.
    let mut s = pkg_scan();
    s.packages[0].name = "heroic-games-launcher-bin-extra".to_string();
    for p in &mut s.packages {
        // Real descriptions, so trailing blanks cannot be mistaken for
        // layout: what is measured is where the columns end.
        p.description =
            Some("a description long enough to fill whatever column it is given here".to_string());
    }
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    for w in (100..=200).step_by(5) {
        let text = render(&app, w, 12);
        let body = text
            .lines()
            .find(|l| l.contains("228.88 MiB"))
            .expect("a package row");
        let inner = body.get(1..body.len() - 1).expect("inside the border");
        let divider = inner.rfind('|').expect("the pane divider");
        let ends = inner[..divider].trim_end().chars().count();
        assert!(
            divider - ends <= 3,
            "{} dead columns at width {w}:\n{text}",
            divider - ends
        );
    }
}

#[test]
fn a_pending_update_reads_accented_under_the_size_sort() {
    let mut s = pkg_scan();
    s.updates = vec![upd("glibc", "1", "2", SourceId::pacman())];
    let mut app = App::new(s, Theme::dark(), AppOptions::test());
    app.open_packages();
    assert_eq!(app.pkg_sort(), crate::tui::app::PkgSort::Size);
    // Off the pending row: the cursor's own highlight would mask it.
    app.pkg_move(1);
    assert_ne!(
        app.selected_package().map(|p| p.name.as_str()),
        Some("glibc")
    );

    // Read the styles back: the pending row's name carries the accent,
    // an up-to-date one does not.
    let backend = TestBackend::new(120, 16);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| {
            draw(frame, &app);
        })
        .expect("draw");
    let buf = terminal.backend().buffer().clone();
    let accent = Theme::dark().accent.fg;
    let rows: Vec<String> = (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .filter_map(|x| buf.cell((x, y)).map(|c| c.symbol().to_string()))
                .collect()
        })
        .collect();
    // The pane titles its report with the same name in the same accent,
    // so only look left of the divider.
    let divider = rows
        .iter()
        .find(|l| l.contains("Name"))
        .and_then(|l| l.rfind('|'))
        .unwrap_or(usize::MAX);
    let name_fg = |needle: &str| {
        for (y, row) in rows.iter().enumerate() {
            match row.find(needle) {
                Some(col) if col < divider => {
                    return buf.cell((col as u16, y as u16)).and_then(|c| c.style().fg);
                }
                _ => {}
            }
        }
        None
    };
    assert_eq!(name_fg("glibc"), accent, "pending row is not accented");
    assert_ne!(name_fg("bash"), accent, "an up-to-date row was accented");
}

#[test]
fn a_cramped_table_keeps_the_version_not_the_reason() {
    let s = pkg_scan();

    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    let text = render(&app, 56, 14);
    assert!(text.contains("Version"), "version dropped:\n{text}");
    assert!(
        !text.contains("Type"),
        "reason survived the squeeze:\n{text}"
    );
    assert!(!text.contains("Size"), "size survived the squeeze:\n{text}");
}

#[test]
fn group_headers_are_set_like_headers_not_like_rows() {
    let mut s = pkg_scan();
    s.updates = vec![upd("glibc", "1", "2", SourceId::pacman())];
    let mut app = App::new(s, Theme::dark(), AppOptions::test());
    app.open_packages();

    let backend = TestBackend::new(120, 16);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| {
            draw(frame, &app);
        })
        .expect("draw");
    let buf = terminal.backend().buffer().clone();
    let style_of = |needle: &str| {
        for y in 0..buf.area.height {
            let row: String = (0..buf.area.width)
                .filter_map(|x| buf.cell((x, y)).map(|c| c.symbol().to_string()))
                .collect();
            if let Some(col) = row.find(needle) {
                return buf.cell((col as u16, y)).map(|c| c.style());
            }
        }
        None
    };
    let theme = Theme::dark();
    let bold = |s: Option<Style>| s.is_some_and(|s| s.add_modifier.contains(Modifier::BOLD));
    assert!(
        bold(style_of("Pending updates")),
        "pending header is not set apart"
    );
    assert_eq!(
        style_of("Pending updates").and_then(|s| s.fg),
        theme.accent.fg,
        "the pending group is the accent's own meaning"
    );
    assert!(
        bold(style_of("Up to date")),
        "up-to-date header is not set apart"
    );
}

#[test]
fn the_columns_move_by_one_for_every_column_of_width() {
    // #57: NAME used to follow one rule in a narrow table and another in a
    // full one, so the surviving column landed somewhere else entirely.
    // Inside either mode the layout must now walk, not jump.
    let app = pkg_app();
    let version_at = |w: u16| -> Option<usize> {
        let text = render(&app, w, 10);
        text.lines().find(|l| l.contains("Name"))?.find("Version")
    };
    for band in [50u16..57, 60..80] {
        let mut last: Option<usize> = None;
        for w in band {
            let Some(x) = version_at(w) else { continue };
            if let Some(prev) = last {
                assert_eq!(
                    x,
                    prev + 1,
                    "VERSION jumped from {prev} to {x} between widths {} and {w}",
                    w - 1
                );
            }
            last = Some(x);
        }
        assert!(last.is_some(), "VERSION never rendered");
    }
}

#[test]
fn the_filter_line_says_which_field_matched() {
    let mut s = pkg_scan();
    s.packages[1].description = Some("the GNU C library and firefox's floor".to_string());
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    app.start_filter();
    for c in "firefox".chars() {
        app.filter_push(c);
    }
    let text = render(&app, 120, 14);
    assert!(text.contains("2 of 3"), "counts missing:\n{text}");
    assert!(text.contains("1 by name"), "fields missing:\n{text}");
    assert!(text.contains("1 by description"), "fields missing:\n{text}");
}

#[test]
fn a_name_only_filter_does_not_explain_itself() {
    let mut app = pkg_app();
    app.start_filter();
    for c in "fire".chars() {
        app.filter_push(c);
    }
    let text = render(&app, 120, 14);
    assert!(text.contains("1 of 3"), "counts missing:\n{text}");
    assert!(
        !text.contains("by name"),
        "noise on the ordinary case:\n{text}"
    );
}

#[test]
fn a_held_db_lock_leads_the_findings_and_a_free_one_is_absent() {
    use crate::analyzer::dblock::DbLock;
    use crate::analyzer::kernel::RunningKernel;
    let mut s = scan_with(Vec::new());
    let mut kernel = pkg("linux-cachyos", SourceId::pacman());
    kernel.version = "7.2.3-1".to_string();
    s.packages = vec![kernel];
    s.kernel = Some(RunningKernel {
        release: "7.2.2-1-cachyos".to_string(),
        modules_present: false,
        updated: Vec::new(),
    });
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    let text = render(&app, 100, 24);
    assert!(!text.contains("pacman db"), "furniture:\n{text}");
    app.set_db_lock(DbLock::Held {
        pid: 4242,
        name: "pacman".into(),
        confidence: crate::model::Confidence::Inferred,
    });
    // 80 columns: the row's narrowest, where a cut hedge would read as fact.
    let text = render(&app, 80, 24);
    let row = |needle: &str| text.lines().position(|l| l.contains(needle));
    assert!(text.contains("likely pacman"), "{text}");
    assert!(text.contains("blocked by pacman db"), "plan row:\n{text}");
    assert!(
        text.contains("likely held by pacman (pid 4242) - wait for it"),
        "the whole sentence rides the border before `u`:\n{text}"
    );
    assert!(
        row("pacman db") < row("reboot"),
        "the lock must lead the findings:\n{text}"
    );
}

#[test]
fn every_lock_sentence_survives_the_80_column_border_under_every_tool() {
    use crate::analyzer::dblock::DbLock;
    use crate::model::Confidence::{Confirmed, Inferred};
    let held = |name: &str, confidence| DbLock::Held {
        pid: 4_194_304,
        name: name.into(),
        confidence,
    };
    for tool in ["sudo", "doas", "pkexec"] {
        for lock in [
            held("pacman-static", Confirmed),
            held("pacman-static", Inferred),
            held("pamac-daemon", Inferred),
            DbLock::Stale,
            DbLock::Unknown,
        ] {
            let opts = AppOptions {
                privilege_tool: Some(tool),
                ..AppOptions::test()
            };
            let mut app = App::new(scan_with(Vec::new()), Theme::none(), opts);
            app.review_later = true;
            let sentence = app
                .theme
                .glyphs
                .prose(lock.explain(Some(tool)).unwrap_or_default());
            app.set_db_lock(lock);
            let text = render(&app, 80, 24);
            assert!(text.contains(&sentence), "{tool}: cut:\n{text}");
        }
    }
}

#[test]
fn stale_services_name_the_key_and_apps_are_told_apart() {
    let stale = |unit: &str| crate::analyzer::services::StaleProcess {
        pid: 1,
        comm: "x".into(),
        unit: Some(unit.into()),
        scope: Some(crate::analyzer::services::UnitScope::User),
        file: "/usr/lib/x".into(),
    };
    let mut s = scan_with(Vec::new());
    s.stale_processes = vec![stale("a.service"), stale("app-b.scope")];
    let app = App::new(s.clone(), Theme::none(), AppOptions::test());
    let text = render(&app, 80, 24);
    assert!(
        text.lines()
            .any(|l| l.contains("1 stale") && l.contains(" S ")),
        "{text}"
    );
    s.stale_processes.remove(0);
    let app = App::new(s, Theme::none(), AppOptions::test());
    assert!(render(&app, 80, 24).contains("1 app to reopen"));
}

#[test]
fn a_finished_update_offers_the_restart_key_only_when_there_is_something() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.start_exec(21, 76, crate::tui::app::ExecKind::Update);
    app.exec_finish(crate::executor::ExecutionReport {
        steps: Vec::new(),
        log_path: "x".into(),
    });
    assert!(!render(&app, 80, 24).contains("S restart services"));
    app.restart_ready = true;
    let text = render(&app, 80, 24);
    assert!(text.contains("S restart services"), "{text}");
    assert!(text.contains("back to the dashboard"), "{text}");
}

#[test]
fn the_system_pane_reports_a_kernel_that_needs_a_reboot() {
    use crate::analyzer::kernel::RunningKernel;
    let mut s = scan_with(Vec::new());
    let mut kernel = pkg("linux-cachyos", SourceId::pacman());
    kernel.version = "7.2.3-1".to_string();
    s.packages = vec![kernel];
    s.kernel = Some(RunningKernel {
        release: "7.2.2-1-cachyos".to_string(),
        modules_present: false,
        updated: Vec::new(),
    });
    let app = App::new(s.clone(), Theme::none(), AppOptions::test());
    let text = render(&app, 100, 24);
    assert!(text.contains("reboot"), "no reboot row:\n{text}");
    assert!(
        text.contains("due - modules gone"),
        "the stronger case must reach the pane:\n{text}"
    );

    // Running what is installed: the row is not furniture.
    s.packages[0].version = "7.2.2-1".to_string();
    let app = App::new(s, Theme::none(), AppOptions::test());
    let text = render(&app, 100, 24);
    assert!(
        !text.contains("reboot"),
        "furniture on a healthy system:\n{text}"
    );
}

#[test]
fn the_mirror_row_takes_the_host_only_when_all_of_it_fits() {
    let long = "2 days behind · m.org";
    let n = long.chars().count();
    assert_eq!(mirror_value("2 days behind".into(), "m.org", n), long);
    assert_eq!(
        mirror_value("2 days behind".into(), "m.org", n - 1),
        "2 days behind"
    );
}

#[test]
fn the_system_pane_reports_a_core_mirror_behind_arch_and_nothing_else() {
    use crate::providers::mirror::MirrorCheck;
    let mut s = scan_with(Vec::new());
    let check = |mirror| MirrorCheck {
        server: "https://mirror.example.org/arch/core/os/x86_64".into(),
        mirror,
        reference: Some(1_793_902_445),
    };
    s.mirror = Some(check(Some(1_793_902_445 - 2 * 86_400)));
    let app = App::new(s.clone(), Theme::none(), AppOptions::test());
    let text = render(&app, 80, 24);
    assert!(text.contains("core mirror"), "no mirror row:\n{text}");
    assert!(text.contains("2 days behind"), "{text}");
    assert!(!text.contains("mirror.example"), "cut host at 80:\n{text}");
    let wide = render(
        &App::new(s.clone(), Theme::none(), AppOptions::test()),
        200,
        50,
    );
    assert!(
        wide.contains("2 days behind - mirror.example.org"),
        "{wide}"
    );

    // Unknown stays in `status`; current is not furniture.
    for m in [None, Some(1_793_902_445 - 60)] {
        s.mirror = Some(check(m));
        let app = App::new(s.clone(), Theme::none(), AppOptions::test());
        let text = render(&app, 80, 24);
        assert!(!text.contains("mirror"), "furniture:\n{text}");
    }
}

#[test]
fn the_cleanup_screen_names_who_shipped_the_packages_no_repo_carries() {
    let mut s = scan_with(Vec::new());
    let mut stranded = pkg("cachyos-hello", SourceId::pacman());
    stranded.foreign = true;
    stranded.signed = true;
    stranded.packager = Some("CachyOS".to_string());
    let mut built_here = pkg("antigravity", SourceId::aur());
    built_here.foreign = true;
    built_here.signed = false;
    built_here.packager = None;
    s.packages = vec![stranded, built_here];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 110, 30);
    assert!(text.contains("no repository"), "row missing:\n{text}");
    assert!(
        text.contains("1 packaged by CachyOS"),
        "the explanation is who shipped it:\n{text}"
    );
}

#[test]
fn the_cleanup_screen_never_suggests_restarting_a_session_scope() {
    use crate::analyzer::services::{StaleProcess, UnitScope};
    let mut s = scan_with(Vec::new());
    s.stale_processes = vec![
        StaleProcess {
            pid: 1,
            comm: "pipewire".to_string(),
            unit: Some("pipewire.service".to_string()),
            scope: Some(UnitScope::User),
            file: "/usr/lib/libc.so.6".to_string(),
        },
        StaleProcess {
            pid: 2,
            comm: "Hyprland".to_string(),
            unit: Some("session-9.scope".to_string()),
            scope: Some(UnitScope::User),
            file: "/usr/lib/libc.so.6".to_string(),
        },
        StaleProcess {
            pid: 3,
            comm: "dbus-broker".to_string(),
            unit: Some("dbus-broker.service".to_string()),
            scope: Some(UnitScope::User),
            file: "/usr/lib/libc.so.6".to_string(),
        },
    ];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 110, 30);
    assert!(text.contains("stale services"), "row missing:\n{text}");
    assert!(text.contains("[inferred]"), "label missing:\n{text}");
    assert!(
        text.contains("systemctl --user restart pipewire.service"),
        "command missing:\n{text}"
    );
    assert!(
        text.contains("log out and back in"),
        "scope advice missing:\n{text}"
    );
    assert!(
        !text.contains("restart session-9.scope"),
        "invalid command:\n{text}"
    );
    assert!(
        !text.contains("restart dbus-broker.service"),
        "session-ending command:\n{text}"
    );
}

#[test]
fn the_dashboard_counts_services_wanting_a_restart() {
    use crate::analyzer::services::{StaleProcess, UnitScope};
    let mut s = scan_with(Vec::new());
    s.stale_processes = vec![StaleProcess {
        pid: 1,
        comm: "pipewire".to_string(),
        unit: Some("pipewire.service".to_string()),
        scope: Some(UnitScope::User),
        file: "/usr/lib/libc.so.6".to_string(),
    }];
    let app = App::new(s, Theme::none(), AppOptions::test());
    let text = render(&app, 100, 24);
    assert!(text.contains("1 stale"), "attention row:\n{text}");

    // Nothing stale: no row, the way the reboot row behaves.
    let app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    let text = render(&app, 100, 24);
    assert!(!text.contains(" stale"), "furniture:\n{text}");
}

#[test]
fn the_cleanup_screen_lists_config_leftovers_as_copiable_text() {
    use crate::analyzer::pacfiles::{PacFile, PacFileKind};
    let mut s = scan_with(Vec::new());
    s.pacfiles = (0..5)
        .map(|i| PacFile {
            path: format!("/etc/conf{i}.conf.pacnew"),
            kind: PacFileKind::Pacnew,
            modified_secs: Some(100 - i),
        })
        .collect();
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 110, 26);
    assert!(text.contains("config leftovers"), "row missing:\n{text}");
    assert!(text.contains("pacdiff"), "suggestion missing:\n{text}");
    // Named, not just counted — but capped, with the rest behind pacdiff.
    assert!(text.contains("/etc/conf0.conf"), "{text}");
    assert!(
        text.contains("2 more"),
        "the cap must say what it hid:\n{text}"
    );
    assert!(!text.contains("--noconfirm"), "{text}");
}

#[test]
fn a_clean_system_still_gets_a_config_leftovers_row() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 110, 26);
    assert!(
        text.contains("config leftovers"),
        "the row must say none rather than vanish:\n{text}"
    );
    assert!(!text.contains("pacdiff"), "nothing to suggest:\n{text}");
}

#[test]
fn brackets_move_the_split() {
    fn divider(app: &App) -> usize {
        let text = render(app, 140, 18);
        // The outer panel border is a '|' too — look inside it.
        text.lines()
            .find(|l| l.contains("Name"))
            .and_then(|l| l.get(1..l.len() - 1))
            .and_then(|l| l.rfind('|'))
            .unwrap_or(0)
    }
    let mut app = pkg_app();
    let start = divider(&app);
    app.resize_pane(6); // ] — a wider pane starts further left
    let wider = divider(&app);
    assert!(
        wider < start,
        "] did not widen the pane: {wider} vs {start}"
    );
    app.resize_pane(-12); // [ — past the start, the other way
    assert!(divider(&app) > wider, "[ did not narrow the pane");
}

#[test]
fn pane_sits_beside_the_table_when_wide_and_under_it_when_narrow() {
    let app = pkg_app();
    // Wide: the pane shares rows with the table, so one line carries both.
    let wide = render(&app, 120, 18);
    assert!(
        wide.lines().any(|l| l.contains("firefox")
            && l.contains("228.88 MiB")
            && l.contains("no description")),
        "pane is not beside the table:\n{wide}"
    );
    // Narrow: it stacks, so no line carries both.
    let narrow = render(&app, 70, 22);
    assert!(
        !narrow
            .lines()
            .any(|l| l.contains("228.88 MiB") && l.contains("no description")),
        "pane is not under the table:\n{narrow}"
    );
    assert!(narrow.contains("no description"), "pane missing:\n{narrow}");
}

#[test]
fn a_flatpak_list_names_the_installation_each_app_is_in() {
    // One flatpak source, two installations (design §13). The list is
    // where they separate: TYPE would be a column of em dashes, since
    // flatpak records no install reason.
    let mut s = scan_with(Vec::new());
    let mut user = pkg("org.gnome.Calculator", SourceId::flatpak());
    user.scope = Some(crate::model::FlatpakScope::User);
    user.description = Some("Calculator".to_string());
    let mut system = pkg("org.gimp.GIMP", SourceId::flatpak());
    system.scope = Some(crate::model::FlatpakScope::System);
    system.description = Some("GIMP".to_string());
    s.packages = vec![user, system];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.on_next(); // flatpak
    app.open_packages();
    let text = render(&app, 130, 18);
    assert!(text.contains("Where"), "column header missing:\n{text}");
    assert!(text.contains("user"), "{text}");
    assert!(text.contains("system"), "{text}");
    // And the pane names it for the row under the cursor.
    assert!(text.contains("installation"), "pane line missing:\n{text}");
}

#[test]
fn the_reason_sort_groups_a_flatpak_list_by_installation() {
    let mut s = scan_with(Vec::new());
    let mut user = pkg("org.gnome.Calculator", SourceId::flatpak());
    user.scope = Some(crate::model::FlatpakScope::User);
    let mut system = pkg("org.gimp.GIMP", SourceId::flatpak());
    system.scope = Some(crate::model::FlatpakScope::System);
    s.packages = vec![user, system];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.on_next();
    app.open_packages();
    while app.pkg_sort() != crate::tui::app::PkgSort::Reason {
        app.cycle_sort();
    }
    let text = render(&app, 130, 18).to_lowercase();
    let user_at = text.find("user apps").expect("user group");
    let system_at = text.find("system apps").expect("system group");
    assert!(user_at < system_at, "user comes first:\n{text}");
}

#[test]
fn package_list_marks_runtimes_in_the_kind_column() {
    let mut s = scan_with(Vec::new());
    let mut platform = pkg("org.gnome.Platform", SourceId::flatpak());
    platform.runtime = true;
    platform.description = Some("GNOME Platform".to_string());
    let mut calc = pkg("org.gnome.Calculator", SourceId::flatpak());
    calc.description = Some("Calculator".to_string());
    s.packages = vec![platform, calc];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.on_next(); // select flatpak on the dashboard
    app.open_packages();
    // Flatpak IDs are long: below this the table drops to name + reason.
    let text = render(&app, 130, 18);
    assert!(text.contains("Kind"), "kind column missing:\n{text}");
    assert!(text.contains("runtime"), "kind missing:\n{text}");
    assert!(text.contains("app"), "kind missing:\n{text}");
    // The pane carries the selected row's description (#56).
    assert!(text.contains("Calculator"), "description missing:\n{text}");
    assert!(text.contains("1 runtime "), "summary missing:\n{text}");
}

#[test]
fn filter_line_shows_query_and_counts() {
    let mut app = pkg_app();
    app.start_filter();
    app.filter_push('f');
    app.filter_push('x');
    let text = render(&app, 78, 18);
    assert!(text.contains("/fx"), "query missing:\n{text}");
    assert!(text.contains("1 of 3"), "counts missing:\n{text}");
    assert!(text.contains("firefox"), "{text}");
    assert!(!text.contains("glibc"), "filtered row leaked:\n{text}");
    assert!(
        text.contains("enter apply"),
        "filter footer missing:\n{text}"
    );
}

#[test]
fn long_downgrade_command_is_one_commented_row_at_80x24() {
    let mut scan = pkg_scan();
    let name = "firefox-developer-edition-with-extra-language-packs";
    scan.packages[0].name = name.into();
    scan.packages[0].version = "99-1".into();
    scan.cached_archives = Some(vec![format!("{name}-1-1-any.pkg.tar.zst")]);
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.set_history("");
    app.open_packages();
    app.toggle_why();
    let text = render(&app, 80, 24);
    let row = text.lines().find(|l| l.contains("pacman -U")).unwrap();
    assert!(
        row.trim_matches('|').trim().starts_with("# sudo pacman -U")
            && row.trim_matches('|').trim().ends_with("... [truncated]"),
        "{text}"
    );
    assert!(!text.contains(".pkg.tar.zst"), "{text}");
    assert!(text.contains("full command: paclens why <pkg>"), "{text}");
}

#[test]
fn why_rows_skip_overflowing_separator() {
    let rows = wrap_lines(vec![Line::raw("abcd efgh")], 4);
    assert_eq!(
        rows.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["abcd", "efgh"]
    );
}

#[test]
fn why_rows_keep_wide_graphemes_and_long_words() {
    let rows = wrap_lines(vec![Line::raw("abc 界界界xyz")], 4);
    assert!(rows.iter().all(|row| row.width() <= 4));
    assert_eq!(
        rows.iter().map(ToString::to_string).collect::<String>(),
        "abc 界界界xyz"
    );
}

#[test]
fn downgrade_why_expands_and_scrolls_at_80x24() {
    let mut scan = pkg_scan();
    scan.packages[1].version = "99-1".into();
    scan.cached_archives = Some(
        (1..=20)
            .map(|v| format!("glibc-{v}-1-any.pkg.tar.zst"))
            .collect(),
    );
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.set_history("");
    app.open_packages();
    app.on_next();
    assert!(render(&app, 80, 24).contains("20 older in cache"));
    app.toggle_why();
    assert_eq!(app.input_mode(), crate::tui::app::InputMode::Why);
    let top = render(&app, 80, 24);
    app.why_scroll = Some(12);
    let text = top + &render(&app, 80, 24);
    for expected in [
        "IgnorePkg",
        "Dependents at risk: bash, firefox",
        "no matching .sig",
        "sudo pacman -U /var/cache/pacman/pkg/glibc-20-1-any.pkg.tar.zst",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    let (_, limit) = expanded_why(&app, Rect::new(0, 0, 80, 24));
    assert!(limit > 0);
    app.why_scroll = Some(limit);
    assert!(render(&app, 80, 24).contains("glibc-1-1-any.pkg.tar.zst"));
    app.back_packages();
    assert_eq!(app.input_mode(), crate::tui::app::InputMode::Packages);
}

#[test]
fn a_ratio_bar_is_full_only_for_all_of_it() {
    let cells = |part, whole| {
        let bar = ratio_bar(Style::new(), Style::new(), part, whole, 6);
        let text: String = bar.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text.chars().count(), 6);
        text
    };
    assert_eq!(cells(0, 10), "──────");
    assert_eq!(cells(1, 1000), "╸─────", "something is not nothing");
    assert_eq!(cells(5, 10), "━━━───");
    assert_eq!(cells(999, 1000), "━━━━━╸", "not done yet");
    assert_eq!(cells(10, 10), "━━━━━━");
    for (part, whole, width) in [(0, 0, 6), (3, 2, 6), (1, 2, 0)] {
        assert!(ratio_bar(Style::new(), Style::new(), part, whole, width).is_empty());
    }
}

#[test]
fn a_version_keeps_the_parts_that_did_not_change() {
    for (old, new, same) in [
        ("1.92.0-1", "1.93.0-1", "1."),
        ("3.12.1-2", "3.12.1-3", "3.12.1-"),
        ("1:1.0", "2:1.0", ""),
        ("1.2", "1.20", "1."),
        ("", "1.0", ""),
        ("1.0-é1", "1.0-é2", "1.0-"),
    ] {
        assert_eq!(&new[..same_version_start(old, new)], same, "{old} {new}");
    }
}

#[test]
fn dark_and_light_keep_the_same_facts() {
    let mut app = pkg_app();
    for screen in 0..8 {
        match screen {
            0 => app.back_packages(),
            1 => app.open_packages(),
            2 => app.open_cleanup(),
            3 => app.open_storage(),
            4 => app = history_app(),
            5 => {
                app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
                app.open_overlaps();
            }
            6 => app.toggle_why(),
            _ => app.toggle_help(),
        }
        for (w, h) in [(80, 24), (130, 34)] {
            app.theme = Theme::resolve(crate::config::ColorTheme::Dark, false);
            let dark = render(&app, w, h);
            app.theme = Theme::resolve(crate::config::ColorTheme::Light, false);
            assert_eq!(dark, render(&app, w, h));
        }
    }
}

#[test]
fn no_color_chrome_is_ascii_across_screens() {
    let mut app = pkg_app();
    assert!(render(&app, 80, 24).is_ascii());
    app.back_packages();
    assert!(render(&app, 80, 24).is_ascii());
    app.toggle_help();
    assert!(render(&app, 80, 24).is_ascii());
    let text = render(&history_app(), 80, 24);
    assert!(text.is_ascii(), "{text}");
}

#[test]
fn a_four_digit_size_keeps_its_first_digit() {
    let mut scan = pkg_scan();
    scan.packages[0].size_bytes = Some(1012 * 1024 * 1024);
    for theme in [Theme::none(), Theme::dark()] {
        let mut app = App::new(scan.clone(), theme, AppOptions::test());
        app.open_packages();
        let text = render(&app, 80, 24);
        assert!(text.contains("1012.00 MiB"), "{text}");
    }
}

#[test]
fn wide_dashboard_keeps_counts_near_the_source_and_lists_whole_names() {
    let app = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        Theme::none(),
        AppOptions::test(),
    );
    let text = render(&app, 210, 44);
    let row = source_row(&text, "pacman");
    assert!(
        row.contains("linux") && row.trim_start().find("1").is_some_and(|x| x < 45),
        "{row}"
    );
}

#[test]
fn review_blocks_a_clipped_secondary_action() {
    let mut app = pkg_app();
    let mut plan = app.update_plan();
    plan.steps[0].command = vec!["cp".into(), "z".repeat(1600)];
    app.armed = Some(plan.clone());
    for key in ["x", "R", "b", "a", "p"] {
        app.review_key = key;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let mut shown = None;
        terminal.draw(|f| shown = draw(f, &app)).unwrap();
        assert_eq!(shown, None);
        assert!(render(&app, 80, 24).contains("blocked: enlarge"));
        terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        terminal.draw(|f| shown = draw(f, &app)).unwrap();
        assert_eq!(shown.as_ref(), Some(&plan));
        assert!(render(&app, 120, 40).contains(&format!("{key} run")));
    }
}

#[test]
fn a_measured_scan_keeps_its_count_beside_the_bar() {
    let mut app = mid_scan_after(&[], true);
    app.theme = Theme::dark();
    app.set_phase(SourceId::pacman(), crate::scanner::Phase::Reading(812));
    let text = render(&app, 130, 34);
    assert!(text.contains("read 812/1840"), "{text}");
    app.set_phase(SourceId::pacman(), crate::scanner::Phase::Measuring(4, 10));
    let text = render(&app, 130, 34);
    assert!(
        text.contains("sizes 4/10") && text.contains("━━━━──────"),
        "{text}"
    );
    app.set_phase(SourceId::pacman(), crate::scanner::Phase::Checking);
    let text = render(&app, 130, 34);
    assert!(text.contains("checking"), "no number, no bar:\n{text}");
}

#[test]
fn the_expanded_why_shows_the_armed_command() {
    let mut app = pkg_app();
    app.toggle_why();
    assert!(render(&app, 80, 24).contains("R remove"));
    app.set_flash("press R again to run: sudo pacman -Rns firefox");
    let text = render(&app, 80, 24);
    assert!(text.contains("run: sudo pacman -Rns firefox"), "{text}");
}

#[test]
fn why_pane_shows_live_verdict_for_the_cursor_row() {
    let mut app = pkg_app();
    // cursor row 0 = firefox (size-sorted) → explicit, nothing requires it.
    let text = render(&app, 110, 20);
    assert!(text.contains("firefox  1"), "pane header missing:\n{text}");
    assert!(text.contains("likely safe"), "{text}");
    assert!(text.contains("[confirmed]"), "{text}");

    app.on_next(); // glibc — needed by bash + firefox
    let text = render(&app, 110, 20);
    assert!(text.contains("glibc  1"), "pane must follow:\n{text}");
    assert!(text.contains("is a dependency"), "{text}");
    assert!(text.contains("bash, firefox"), "{text}");
}

#[test]
fn why_pane_shows_when_the_package_arrived() {
    let mut app = pkg_app();
    app.set_history(
        "\
[2026-05-29T10:00:00+0530] [ALPM] transaction started
[2026-05-29T10:00:01+0530] [ALPM] installed firefox (1.0-1)
[2026-05-29T10:00:02+0530] [ALPM] transaction completed
",
    );
    let text = render(&app, 110, 20);
    assert!(text.contains("history"), "history row missing:\n{text}");
    assert!(text.contains("2026-05-29"), "install date missing:\n{text}");
}

#[test]
fn why_pane_omits_history_the_log_does_not_have() {
    // Nothing seeded — the pane says nothing rather than guessing.
    let app = pkg_app();
    let text = render(&app, 110, 20);
    assert!(!text.contains("history"), "history claimed:\n{text}");
}

#[test]
fn why_pane_draws_the_dependency_chain_with_labels() {
    let mut s = scan_with(Vec::new());
    s.packages = vec![
        rich_pkg("bash", InstallReason::Explicit, None, &["readline"]),
        rich_pkg("readline", InstallReason::Dependency, None, &["glibc"]),
        rich_pkg("glibc", InstallReason::Dependency, None, &[]),
    ];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    app.pkg_move(1); // glibc (name-sorted: bash, glibc, readline)
    let text = render(&app, 100, 22);
    assert!(text.contains("glibc  1"), "pane header missing:\n{text}");
    assert!(text.contains("chain"), "chain section missing:\n{text}");
    // Confirmed links go unmarked; the verdict carries the label.
    assert!(text.contains("`- readline"), "edge missing:\n{text}");
    assert!(text.contains("`- bash"), "nested edge missing:\n{text}");
    assert!(!text.contains("readline [confirmed]"), "{text}");
}

#[test]
fn why_pane_labels_flatpak_runtime_edges_inferred() {
    let mut s = scan_with(Vec::new());
    let mut app_pkg = pkg("org.x.App", SourceId::flatpak());
    app_pkg.depends_on = vec!["org.gnome.Platform".to_string()];
    let mut runtime = pkg("org.gnome.Platform", SourceId::flatpak());
    runtime.runtime = true;
    s.packages = vec![app_pkg, runtime];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.on_next(); // select the flatpak-user source
    app.open_packages();
    // name-sorted: org.gnome.Platform is row 0. Wide enough that the
    // pane does not wrap the label being asserted.
    let text = render(&app, 130, 22);
    assert!(
        text.contains("org.gnome.Platform  1"),
        "pane header missing:\n{text}"
    );
    assert!(text.contains("flatpak runtime"), "{text}");
    assert!(
        text.contains("org.x.App [inferred]"),
        "inferred edge label missing:\n{text}"
    );
    assert!(text.contains("is a dependency"), "{text}");
    assert!(text.contains("[inferred]"), "{text}");
}

#[test]
fn why_pane_calls_a_flatpak_app_self_contained() {
    let mut s = scan_with(Vec::new());
    let mut app_pkg = pkg("org.x.App", SourceId::flatpak());
    app_pkg.depends_on = vec!["org.gnome.Platform".to_string()];
    let mut runtime = pkg("org.gnome.Platform", SourceId::flatpak());
    runtime.runtime = true;
    s.packages = vec![app_pkg, runtime];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.on_next(); // select the flatpak-user source
    app.open_packages();
    app.pkg_move(1); // app follows the runtime in name order
    let text = render(&app, 100, 22);
    assert!(
        text.contains("org.x.App  1"),
        "pane header missing:\n{text}"
    );
    assert!(text.contains("self-contained"), "{text}");
    assert!(text.contains("| unused"), "{text}");
    assert!(text.contains("likely safe"), "{text}");
    assert!(text.contains("[confirmed]"), "{text}");
}

#[test]
fn empty_filter_result_says_how_to_recover() {
    let mut app = pkg_app();
    app.start_filter();
    app.filter_push('z');
    app.filter_push('z');
    let text = render(&app, 78, 18);
    assert!(text.contains("no matches"), "{text}");
    assert!(text.contains("0 of 3"), "{text}");
}

// --- overlap screen ---
fn overlap_scan() -> crate::model::ScanResult {
    let mut s = scan_with(Vec::new());
    let mut native = rich_pkg("firefox", InstallReason::Explicit, None, &[]);
    native.version = "128.0-1".to_string();
    let mut flat = pkg("org.mozilla.firefox", SourceId::flatpak());
    flat.description = Some("Firefox".to_string());
    flat.version = "128.0".to_string();
    s.packages = vec![native, flat];
    s
}

#[test]
fn overlap_screen_lists_candidates_with_the_tradeoff_pane() {
    let mut s = overlap_scan();
    s.flatpak_profile_sizes
        .insert("org.mozilla.firefox".to_string(), 52_428_800);
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_overlaps();
    let text = render(&app, 100, 26);
    assert!(text.contains("1 installed twice"), "title missing:\n{text}");
    assert!(text.contains("Firefox"), "{text}");
    assert!(text.contains("128.0-1"), "native version missing:\n{text}");
    assert!(text.contains("confirmed"), "confidence missing:\n{text}");
    assert!(text.contains("known map"), "match method missing:\n{text}");
    assert!(text.contains("Compared"), "{text}");
    assert!(text.contains("sandboxing"), "{text}");
    assert!(text.contains("pacman (rolling)"), "{text}");
    assert!(
        text.contains("~/.var/app/org.mozilla.firefox (50.00 MiB)"),
        "profile path/size missing:\n{text}"
    );
    assert!(
        text.contains("native - explicitly installed"),
        "primary heuristic missing:\n{text}"
    );
    assert!(text.contains("enter migrate"), "{text}");
    assert!(text.contains("esc back"), "{text}");
}

#[test]
fn migrate_pane_replaces_the_tradeoff_on_enter() {
    let mut s = overlap_scan();
    s.profile_dir_sizes
        .insert("~/.mozilla".to_string(), 1_200_000_000);
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.toggle_why();
    let text = render(&app, 110, 26);
    // Explicit native + unknown flatpak → primary native → to-native.
    assert!(
        text.contains("Migrate Firefox -> native [confirmed]"),
        "pane title missing:\n{text}"
    );
    assert!(text.contains("(not present)"), "{text}");
    assert!(
        text.contains("-> ~/.mozilla  (exists, 1.12 GiB)"),
        "target annotation missing:\n{text}"
    );
    assert!(text.contains("! close Firefox everywhere"), "{text}");
    assert!(
        text.contains("! copying by hand? back up both sides"),
        "{text}"
    );
    assert!(
        !text.contains("sandboxing"),
        "tradeoff must be gone:\n{text}"
    );
    assert!(text.contains("d flip direction"), "footer keys:\n{text}");
    assert!(text.contains("enter close"), "{text}");
}

#[test]
fn migrate_pane_flips_direction_on_d() {
    let mut s = overlap_scan();
    s.profile_dir_sizes
        .insert("~/.mozilla".to_string(), 1_200_000_000);
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.toggle_why();
    app.flip_migrate_direction();
    let text = render(&app, 110, 26);
    assert!(
        text.contains("Migrate Firefox -> flatpak [confirmed]"),
        "{text}"
    );
    assert!(text.contains("~/.mozilla  1.12 GiB"), "{text}");
    assert!(
        text.contains("-> ~/.var/app/org.mozilla.firefox/.mozilla"),
        "{text}"
    );
}

#[test]
fn migrate_footer_offers_run_then_remove() {
    let mut s = overlap_scan();
    s.profile_dir_sizes
        .insert("~/.mozilla".to_string(), 1_200_000_000);
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.toggle_why();
    let text = render(&app, 110, 26);
    assert!(text.contains("x copy"), "{text}");
    assert!(text.contains("nothing deleted"), "{text}");
    assert!(!text.contains("R remove source"), "{text}");

    // A successful copy run arms R.
    app.stage_removal(Some(Ok(crate::tui::app::StagedRemoval {
        report: app.migration_report().unwrap(),
        candidate: app.selected_overlap().unwrap().clone(),
        backup: Some("/b".to_string()),
    })));
    app.start_exec(10, 40, ExecKind::Migrate);
    app.exec_finish(report());
    let report = app.take_exec_report().expect("report");
    app.finish_migration(&report);
    let text = render(&app, 110, 26);
    assert!(text.contains("R remove source"), "{text}");
    assert!(text.contains("esc keep it"), "{text}");
    assert!(text.contains("verify the target launched"), "{text}");
}

#[test]
fn migrate_pane_without_data_says_nothing_to_migrate() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.toggle_why();
    let text = render(&app, 110, 26);
    assert!(text.contains("nothing to migrate"), "{text}");
}

#[test]
fn overlap_screen_without_profile_says_none_found() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    let text = render(&app, 100, 26);
    assert!(text.contains("none found"), "{text}");
}

#[test]
fn empty_overlap_screen_shows_the_way_back() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.open_overlaps();
    let text = render(&app, 90, 20);
    assert!(text.contains("Nothing is installed twice"), "{text}");
    assert!(text.contains("esc back"), "{text}");
}

#[test]
fn the_key_list_names_the_overlap_screen() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.toggle_help();
    let text = render(&app, 160, 40);
    let words: Vec<&str> = text.split_whitespace().collect();
    assert!(words.windows(2).any(|w| w == ["o", "overlaps"]), "{text}");
}

/// The dashboard says the same thing `paclens status` does (P5): which
/// capability the missing helper costs, and what restores it.
#[test]
fn dashboard_shows_a_helperless_aur_as_inactive() {
    use crate::providers::aur::HelperChoice;
    let mut s = scan_with(Vec::new());
    s.packages.push(pkg("tool", SourceId::aur()));
    s.packages.push(pkg("org.app", SourceId::flatpak()));
    s.aur_helper = HelperChoice::None;
    // The fixture already carries the aur row; this test only decides
    // whether it can run.
    for source in s.sources.iter_mut().filter(|s| s.id == SourceId::aur()) {
        source.available = false;
    }
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    // The row reads as inactive rather than broken: it lists AUR packages
    // perfectly well, it just cannot check them (2026-09-12). What is
    // missing, and the fix, is the note — which waits for the cursor.
    let text = render(&app, 110, 30);
    let row = source_row(&text, "aur");
    assert!(row.contains("no helper"), "row: {row:?}");
    assert!(
        !row.contains("not found"),
        "the source is not missing: {row:?}"
    );
    assert!(
        !text.contains("install paru/yay/pikaur"),
        "note must wait for the aur row to be selected:\n{text}"
    );

    select_aur(&mut app);
    let text = render(&app, 110, 30);
    assert!(
        text.contains("install paru/yay/pikaur"),
        "note missing once aur is selected:\n{text}"
    );
}

/// Walk the sources cursor to the aur row.
fn select_aur(app: &mut App) {
    for _ in 0..app.rows().len() {
        if app.dash_source().map(|s| s.id.clone()) == Some(SourceId::aur()) {
            return;
        }
        app.on_next();
    }
    panic!("no aur row to select");
}

/// A stale pin is surfaced on the dashboard too, even though the source is
/// working — silently using a helper other than the configured one is the
/// unexplained behaviour design §2 rules out.
#[test]
fn dashboard_reports_a_stale_pin() {
    use crate::providers::aur::{AurHelper, HelperChoice};
    let mut s = scan_with(Vec::new());
    s.packages.push(pkg("tool", SourceId::aur()));
    s.packages.push(pkg("org.app", SourceId::flatpak()));
    s.aur_helper = HelperChoice::FellBack {
        configured: "yay".to_string(),
        to: AurHelper::Paru,
    };
    // The fixture already carries an aur row; a helper was found, so it
    // is available — degraded, not missing.
    for source in s.sources.iter_mut().filter(|s| s.id == SourceId::aur()) {
        source.available = true;
        source.last_scanned = Some(Utc::now());
    }
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    assert!(
        !render(&app, 110, 30).contains("no yay, using paru"),
        "a stale pin must not interrupt the pacman row"
    );

    select_aur(&mut app);
    let text = render(&app, 110, 30);
    assert!(text.contains("no yay, using paru"), "{text}");
}

/// The row is marked whatever the cursor is doing. The note is the
/// explanation and stays behind the cursor; the marker is the reason you
/// would move the cursor there at all.
#[test]
fn an_inactive_row_reads_as_present_not_missing() {
    // STATUS is twelve columns wide. "no cargo-update" needed seventeen
    // and came out clipped mid-word, so the row says what it can in the
    // width it has and the system pane carries the tool's name.
    let mut s = scan_with(Vec::new());
    s.packages.push(pkg("tool", SourceId::cargo()));
    s.packages.push(pkg("org.app", SourceId::flatpak()));
    s.sources.push(Source {
        id: SourceId::cargo(),
        kind: crate::model::SourceKind::Cargo,
        available: false,
        last_scanned: None,
        accurate_updates: false,
        scan_error: None,
    });
    let app = App::new(s, Theme::none(), AppOptions::test());
    let text = render(&app, 110, 30);
    let row = source_row(&text, "cargo");
    // Inactive, not broken: it lists crates, it just cannot check them.
    assert!(!row.contains(" ok"), "row: {row:?}");
    // The hollow glyph, not the filled one — the state has to read in a
    // terminal where grey and green look alike.
    let theme = Theme::none();
    assert!(
        row.contains(&format!("{} inventory", theme.glyphs.unavailable)),
        "inactive should wear the hollow glyph: {row:?}"
    );
    assert!(
        !row.contains(&format!("{} ok", theme.glyphs.available)),
        "inactive must not look identical to a working source: {row:?}"
    );
    assert!(!row.contains('!'), "marked as a problem:\n{row}");
    assert!(
        !row.contains("not found"),
        "the source is not missing: {row:?}"
    );
    // Nothing in the cell may run off the end of it.
    for word in ["not found", "ok"] {
        if let Some(at) = row.find(word) {
            assert!(row[at..].contains(word), "the reason is cut off: {row:?}");
        }
    }
}

#[test]
fn the_pane_note_follows_whichever_source_is_selected() {
    // The note used to be the aur helper's alone; any degraded source
    // gets one now (#11).
    let mut s = scan_with(Vec::new());
    s.packages.push(pkg("tool", SourceId::cargo()));
    s.packages.push(pkg("org.app", SourceId::flatpak()));
    s.sources.push(Source {
        id: SourceId::cargo(),
        kind: crate::model::SourceKind::Cargo,
        available: false,
        last_scanned: None,
        accurate_updates: false,
        scan_error: None,
    });
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    // Move the cursor onto the cargo row.
    for _ in 0..app.rows().len() {
        if app.dash_source().is_some_and(|s| s.id == SourceId::cargo()) {
            break;
        }
        app.on_next();
    }
    let text = render(&app, 110, 30);
    assert!(
        text.contains("install cargo-update"),
        "the pane should explain the selected source:\n{text}"
    );
}

#[test]
fn a_degraded_aur_row_is_marked_without_selecting_it() {
    use crate::providers::aur::{AurHelper, HelperChoice};
    let mut s = scan_with(Vec::new());
    s.packages.push(pkg("tool", SourceId::aur()));
    s.packages.push(pkg("org.app", SourceId::flatpak()));
    s.aur_helper = HelperChoice::FellBack {
        configured: "yay".to_string(),
        to: AurHelper::Paru,
    };
    // The fixture already carries the aur row; this test only decides
    // whether it can run.
    for source in s.sources.iter_mut().filter(|s| s.id == SourceId::aur()) {
        source.available = true;
        source.last_scanned = Some(Utc::now());
    }
    let app = App::new(s, Theme::none(), AppOptions::test());
    let text = render(&app, 110, 30);
    assert!(source_row(&text, "aur").contains("! ok"));
    // Not selected, so no explanation yet.
    assert!(!text.contains("no yay, using paru"), "{text}");
    // And a healthy source is untouched.
    assert!(!source_row(&text, "pacman").contains("ok"));
}

#[test]
fn dashboard_at_80_columns_keeps_counts_and_new_versions_whole() {
    let mut scan = scan_with(vec![upd(
        "alsa-card-profiles",
        "1:1.6.8-1",
        "1:1.6.9-1",
        SourceId::pacman(),
    )]);
    scan.packages = (0..1950)
        .map(|i| pkg(&format!("pkg{i}"), SourceId::pacman()))
        .collect();
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    let text = render(&app, 80, 24);
    let row = source_row(&text, "pacman");
    assert!(row.contains("[x] pacman"), "toggle lost:\n{text}");
    assert!(row.contains("1950"), "installed count clipped:\n{text}");
    assert!(row.contains(" 1 "), "update count clipped:\n{text}");
    assert!(
        text.contains("alsa-card-profiles"),
        "package name clipped:\n{text}"
    );
    assert!(text.contains("1:1.6.9-1"), "new version clipped:\n{text}");
    assert!(
        !text.contains("1:1.6.8-1"),
        "old version took the new one's space:\n{text}"
    );
    app.toggle_selected();
    let text = render(&app, 80, 24);
    assert!(
        source_row(&text, "pacman").contains("[ ] pacman"),
        "off state lost:\n{text}"
    );
}

/// The dashboard table row for `name`.
///
/// Anchored past the table header: other lines may name the source too.
fn source_row<'a>(text: &'a str, name: &str) -> &'a str {
    text.lines()
        .skip_while(|l| !l.contains("Inst."))
        .find(|l| l.contains(&format!(" {name} ")))
        .unwrap_or_else(|| panic!("no {name} row in:\n{text}"))
}

/// Selecting a healthy source must not carry the aur note along with it —
/// the note belongs to the row it describes.
#[test]
fn the_helper_note_follows_the_cursor_off_the_aur_row() {
    use crate::providers::aur::HelperChoice;
    let mut s = scan_with(Vec::new());
    s.packages.push(pkg("tool", SourceId::aur()));
    s.packages.push(pkg("org.app", SourceId::flatpak()));
    s.aur_helper = HelperChoice::None;
    // The fixture already carries the aur row; this test only decides
    // whether it can run.
    for source in s.sources.iter_mut().filter(|s| s.id == SourceId::aur()) {
        source.available = false;
    }
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    select_aur(&mut app);
    assert!(render(&app, 110, 30).contains("install paru/yay/pikaur"));

    app.on_prev();
    assert!(
        !render(&app, 110, 30).contains("install paru/yay/pikaur"),
        "note should be gone once another source is selected"
    );
}

/// On a healthy system the note is absent — it must not eat a row of the
/// sources pane permanently.
#[test]
fn dashboard_prints_no_note_when_the_helper_is_fine() {
    let app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    let text = render(&app, 110, 30);
    assert!(!text.contains("aur:"), "unexpected note:\n{text}");
    assert!(!text.contains("no helper"), "{text}");
}

// --- cleanup screen ---

/// The build-cache row and its suggestion name the helper actually in use.
/// A yay user reading "paru build cache" would be looking at a figure
/// attributed to a tool they do not have, and copying a command that would
/// not run (design §3).
#[test]
fn cache_pane_names_the_helper_in_use_not_paru() {
    let mut s = scan_with(Vec::new());
    s.aur_helper =
        crate::providers::aur::HelperChoice::Detected(crate::providers::aur::AurHelper::Yay);
    s.cache_sizes.aur_cache_bytes = Some(9_000_000_000);
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 110, 24);
    assert!(text.contains("yay build cache"), "{text}");
    assert!(text.contains("yay -Sc --aur"), "{text}");
    assert!(
        !text.contains("paru"),
        "paru must not appear at all:\n{text}"
    );
}

/// No helper means no build-cache row and no clean suggestion — nothing to
/// attribute, so nothing is claimed.
#[test]
fn cache_pane_omits_the_build_cache_without_a_helper() {
    let mut s = scan_with(Vec::new());
    s.aur_helper = crate::providers::aur::HelperChoice::None;
    s.cache_sizes.aur_cache_bytes = Some(9_000_000_000);
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 110, 24);
    assert!(!text.contains("build cache"), "{text}");
    assert!(!text.contains("-Sc"), "{text}");
}

#[test]
fn cache_pane_shows_honest_reclaimable_and_paru_cache() {
    let mut s = scan_with(Vec::new());
    s.cache_sizes.pacman_cache_bytes = Some(11_000_000_000);
    s.cache_sizes.pacman_cache_reclaimable_bytes = Some(0);
    s.cache_sizes.aur_cache_bytes = Some(9_000_000_000);
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 110, 24);
    assert!(
        text.contains("(nothing to reclaim)"),
        "honesty note missing:\n{text}"
    );
    assert!(
        !text.contains("paccache -rk3"),
        "pointless suggestion must be hidden:\n{text}"
    );
    assert!(text.contains("paru build cache"), "{text}");
    assert!(text.contains("8.38 GiB"), "paru size missing:\n{text}");
    assert!(text.contains("paru -Sc --aur"), "{text}");

    // A real reclaimable number shows inline and keeps the suggestion.
    let mut s = scan_with(Vec::new());
    s.cache_sizes.pacman_cache_bytes = Some(11_000_000_000);
    s.cache_sizes.pacman_cache_reclaimable_bytes = Some(846_000_000);
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 110, 24);
    assert!(
        text.contains("(806.81 MiB reclaimable)"),
        "reclaimable missing:\n{text}"
    );
    assert!(text.contains("paccache -rk3"), "{text}");
    let small = render(&app, 80, 24);
    assert!(small.contains("p pacman cache"), "{small}");
    assert!(!text.contains("paru build cache"), "no paru row:\n{text}");
    assert!(!text.contains("paru -Sc --aur"), "{text}");
}

#[test]
fn the_wheel_finds_its_pane_and_the_attention_pane_scrolls_to_its_end() {
    let mut scan = scan_with(Vec::new());
    scan.packages = vec![rich_pkg("lib", InstallReason::Dependency, Some(1), &[])];
    scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(1_000_000);
    scan.stale_processes = vec![crate::analyzer::services::StaleProcess {
        pid: 1,
        comm: "pipewire".into(),
        unit: Some("pipewire.service".into()),
        scope: Some(crate::analyzer::services::UnitScope::User),
        file: "/usr/lib/libc.so.6".into(),
    }];
    scan.sources.extend(
        (0..5)
            .map(|n| {
                let mut src = scan.sources[0].clone();
                src.id = SourceId(format!("extra{n}"));
                src.last_scanned = None;
                src
            })
            .collect::<Vec<_>>(),
    );
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.set_db_lock(crate::analyzer::dblock::DbLock::Unknown);
    let area = Rect::new(0, 0, 80, 16);
    let [sources, attention, updates, _] = panes_on_screen(area, &app).unwrap();
    let at = |r: Rect| dash_pane_at(area, &app, r.x + 1, r.y + 1);
    assert_eq!(at(sources), Some(DashPane::Sources));
    assert_eq!(at(attention), Some(DashPane::Attention));
    assert_eq!(at(updates), Some(DashPane::Updates));
    app.open_packages();
    assert_eq!(dash_pane_at(area, &app, 5, 5), None, "another screen");
    app.back_packages();

    let limit = attention_limit(area, &app);
    let text = render(&app, area.width, area.height);
    assert!(
        limit > 0 && text.contains(&format!("v {limit} more")),
        "{text}"
    );
    assert!(!text.contains("pacman cache"), "{text}");
    app.wheel(Some(DashPane::Attention), 1);
    app.wheel(Some(DashPane::Attention), 1);
    assert_eq!(app.dash_focus(), DashPane::Sources, "focus stays");
    app.attention_scroll = app.attention_scroll.min(limit);
    let text = render(&app, area.width, area.height);
    assert!(
        text.contains("pacman cache") && !text.contains(" more"),
        "{text}"
    );
}

#[test]
fn restarting_services_starts_empty_and_shows_the_exact_command() {
    use crate::analyzer::{StaleUnit, services::UnitScope};
    let unit = |i: usize| StaleUnit {
        unit: format!("unit-number-{i}.service"),
        scope: UnitScope::User,
        processes: vec!["proc".into()],
        files: Vec::new(),
        session_critical: false,
    };
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    let view = RestartView::new((0..45).map(unit).collect(), vec!["me.service".into()], true);
    app.restart = Some(view);
    let area = Rect::new(0, 0, 80, 24);
    let text = render(&app, 80, 24);
    assert!(
        text.contains("nothing picked") && !text.contains("[x]"),
        "{text}"
    );
    assert!(text.contains("1 not offered: me.service"), "{text}");
    app.restart.as_mut().unwrap().move_by(1);
    app.restart.as_mut().unwrap().toggle();
    let text = render(&app, 80, 24);
    assert!(
        text.contains("user  systemctl --user restart -- unit-number-1.service"),
        "{text}"
    );
    assert!(restart_fits(area, &app));
    app.restart.as_mut().unwrap().move_by(99);
    let text = render(&app, 80, 24);
    assert!(text.contains("> [ ] system services"), "{text}");
    app.restart.as_mut().unwrap().toggle();
    let text = render(&app, 80, 24);
    assert!(
        text.contains("root  sudo -v") && text.contains("sudo checkservices -P"),
        "{text}"
    );
    // Everything: the commands do not fit, so enter must not run them.
    app.restart.as_mut().unwrap().toggle_all();
    assert!(!restart_fits(area, &app));
    assert!(render(&app, 80, 24).contains("enter blocked"));
    app.restart.as_mut().unwrap().toggle_all();
    assert!(app.restart.as_ref().unwrap().plan().is_empty());
}

#[test]
fn orphan_sizes_leave_the_names_their_room() {
    for (bytes, size) in [(4_487_905, "4.28 MiB"), (1_061_977_784, "1012.78 MiB")] {
        let mut s = scan_with(Vec::new());
        let name = "appimagelauncher";
        s.packages = vec![rich_pkg(name, InstallReason::Dependency, Some(bytes), &[])];
        let mut app = App::new(s, Theme::none(), AppOptions::test());
        app.open_cleanup();
        let text = render(&app, 80, 24);
        assert!(text.contains(size), "{text}");
        assert!(size.len() > 10 || text.contains(name), "{text}");
    }
}

#[test]
fn cleanup_screen_shows_orphans_cache_and_suggestions() {
    let mut s = scan_with(Vec::new());
    s.cache_sizes.pacman_cache_bytes = Some(7_600_000_000);
    let mut orphan = rich_pkg("leafdep", InstallReason::Dependency, Some(2_000_000), &[]);
    orphan.version = "1.0-1".to_string();
    let mut rt = pkg("org.kde.Platform", SourceId::flatpak());
    rt.runtime = true;
    rt.size_bytes = Some(457_000_000);
    s.packages = vec![orphan, rt];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 100, 24);
    assert!(text.contains("1 orphan candidate"), "title:\n{text}");
    assert!(text.contains("leafdep"), "{text}");
    assert!(text.contains("1.91 MiB"), "orphan size missing:\n{text}");
    assert!(text.contains("pacman cache"), "{text}");
    assert!(text.contains("7.08 GiB"), "cache size missing:\n{text}");
    assert!(text.contains("unused runtimes"), "{text}");
    assert!(text.contains("435.83 MiB"), "runtime size missing:\n{text}");
    assert!(text.contains("paccache -rk3"), "{text}");
    assert!(text.contains("flatpak uninstall --unused"), "{text}");
    assert!(
        !text.contains("sudo pacman -Rns"),
        "bulk removal suggestion:\n{text}"
    );
    assert!(text.contains("enter why"), "{text}");
    let small = render(&app, 80, 24);
    assert!(
        !small.contains("p pacman cache"),
        "the figure is unknown:\n{small}"
    );
    assert!(!small.contains("R remove"), "why is not open:\n{small}");

    // Enter swaps the right pane to the orphan's why report.
    app.toggle_why();
    let text = render(&app, 100, 24);
    assert!(text.contains("why - leafdep"), "why pane missing:\n{text}");
    assert!(text.contains("likely safe"), "{text}");
    assert!(
        !text.contains("paccache"),
        "cache pane still visible:\n{text}"
    );
}

#[test]
fn checklist_orders_urgent_findings_before_housekeeping() {
    use crate::analyzer::{
        kernel::RunningKernel,
        pacfiles::{PacFile, PacFileKind},
        services::{StaleProcess, UnitScope},
    };
    let mut scan = scan_with(Vec::new());
    let mut kernel = pkg("linux-cachyos", SourceId::pacman());
    kernel.version = "7.2.3-1".into();
    scan.packages = vec![
        kernel,
        rich_pkg("leaf", InstallReason::Dependency, Some(1), &[]),
    ];
    scan.kernel = Some(RunningKernel {
        release: "7.2.2-1-cachyos".into(),
        modules_present: false,
        updated: Vec::new(),
    });
    scan.stale_processes.push(StaleProcess {
        pid: 2,
        comm: "demo".into(),
        unit: Some("demo.service".into()),
        scope: Some(UnitScope::User),
        file: "/usr/lib/example".into(),
    });
    scan.pacfiles.push(PacFile {
        path: "/etc/demo.pacnew".into(),
        kind: PacFileKind::Pacnew,
        modified_secs: None,
    });
    scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(4096);
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.open_cleanup();
    for word in [
        "Reboot required",
        "demo.service",
        "/etc/demo",
        "orphan candidate",
        "reclaimable",
    ] {
        let text = render(&app, 80, 24);
        assert!(
            text.lines().next().unwrap().contains(word),
            "{word}: {text}"
        );
        app.next_finding();
    }
    app.back_cleanup();
    assert_eq!(app.screen(), Screen::Dashboard);
}

#[test]
fn cleanup_does_not_claim_absent_checks_are_clean() {
    let mut app = App::new(ScanResult::empty(), Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 80, 24);
    for name in [
        "stale services",
        "config leftovers",
        "unused runtimes",
        "pacman cache",
        "reboot",
        "no repository",
        "orphans",
    ] {
        assert!(
            text.lines()
                .any(|line| line.contains(name) && line.contains("unknown")
                    || line.contains("config") && line.contains("partly read")),
            "{name}: {text}"
        );
    }
}

#[test]
fn empty_cleanup_screen_celebrates() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.open_cleanup();
    let text = render(&app, 90, 20);
    assert!(text.contains("no orphan candidates"), "{text}");
    assert!(text.contains("esc back"), "{text}");
}

#[test]
fn the_key_list_names_the_cleanup_screen() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.toggle_help();
    let text = render(&app, 160, 40);
    let words: Vec<&str> = text.split_whitespace().collect();
    assert!(words.windows(2).any(|w| w == ["c", "cleanup"]), "{text}");
}

#[test]
fn failed_scan_is_not_a_green_zero_on_dashboard() {
    let mut scan = scan_with(vec![upd("app", "1", "2", SourceId::flatpak())]);
    scan.sources[0].scan_error = Some("checkupdates exited with code 1".to_string());
    let app = App::new(scan, Theme::none(), AppOptions::test());
    let text = render(&app, 100, 24);
    assert!(
        text.contains("scan failed")
            && text
                .lines()
                .any(|line| line.contains("scan failed") && line.matches('-').count() >= 2),
        "{text}"
    );
    assert!(
        text.contains("Scan failed, L for the log"),
        "pending pane:\n{text}"
    );
    assert!(
        !text.contains("pacman is up to date"),
        "false zero:\n{text}"
    );
}

/// A scan in flight with a *previous* scan behind it, so the estimate has
/// a number to climb toward. `big` gives pacman a realistic package count.
fn mid_scan_after(landed: &[SourceId], big: bool) -> App {
    let mut full = scan_with(vec![
        upd("linux", "6.9.1", "6.9.2", SourceId::pacman()),
        upd("timr-bin", "1", "2", SourceId::aur()),
    ]);
    full.packages = if big {
        (0..1840)
            .map(|i| pkg(&format!("pkg{i}"), SourceId::pacman()))
            .chain([pkg("org.gnome.Calculator", SourceId::flatpak())])
            .collect()
    } else {
        vec![
            pkg("linux", SourceId::pacman()),
            pkg("bash", SourceId::pacman()),
            pkg("org.gnome.Calculator", SourceId::flatpak()),
            pkg("timr-bin", SourceId::aur()),
        ]
    };
    let mut app = App::new(full.clone(), Theme::none(), AppOptions::test());
    let mut partial = full;
    for source in partial.sources.iter_mut() {
        source.last_scanned = landed.contains(&source.id).then(Utc::now);
    }
    partial.packages.retain(|p| landed.contains(&p.source_id));
    partial.updates.retain(|u| landed.contains(&u.source_id));
    app.replace_scan_partial(partial);
    app
}

fn mid_scan(landed: &[SourceId]) -> App {
    let mut s = scan_with(vec![upd("linux", "6.9.1", "6.9.2", SourceId::pacman())]);
    s.packages = vec![
        pkg("linux", SourceId::pacman()),
        pkg("bash", SourceId::pacman()),
        pkg("org.gnome.Calculator", SourceId::flatpak()),
    ];
    for source in s.sources.iter_mut() {
        source.last_scanned = landed.contains(&source.id).then(Utc::now);
    }
    s.packages.retain(|p| landed.contains(&p.source_id));
    s.updates.retain(|u| landed.contains(&u.source_id));
    let mut app = App::new(s.clone(), Theme::none(), AppOptions::test());
    app.replace_scan_partial(s);
    app
}

#[test]
fn a_scanning_dashboard_never_claims_a_number_it_does_not_have() {
    let text = render(&mid_scan(&[]), 104, 20);
    assert!(
        !text.contains("up to date"),
        "claimed clean mid-scan:\n{text}"
    );
    assert!(
        !text.contains("nothing to run"),
        "claimed an empty plan mid-scan:\n{text}"
    );
    assert!(
        text.contains("checking for updates"),
        "the plan line must say it does not know yet:\n{text}"
    );
    // No placeholder in the count columns either — an empty cell, not a
    // dash that could be read as a value. (The cache size's own "—" is a
    // different question: that one is genuinely unknown and settled.)
    for row in text.lines().filter(|l| l.contains("* scanning")) {
        assert!(!row.contains('—'), "a dash sits in a count column:\n{row}");
    }
}

#[test]
fn an_unfinished_row_says_scanning_and_marks_nothing() {
    // One word, in the column that exists for row state and that no width
    // ever drops. No punctuation on any number.
    let text = render(&mid_scan_after(&[], false), 88, 10);
    let row = text
        .lines()
        .find(|l| l.contains(" pacman"))
        .expect("pacman row");
    assert!(!row.contains('~'), "a number was marked:\n{row}");
    assert!(row.contains("scanning"), "row state:\n{row}");
}

#[test]
fn a_row_says_what_its_lane_is_doing() {
    use crate::scanner::Phase;
    let status = |app: &App, width: u16, id: &str| {
        let text = render(app, width, 24);
        text.lines()
            .skip_while(|l| !l.contains("Inst."))
            .find(|l| l.contains(&format!(" {id} ")))
            .expect("row")
            .chars()
            .take(width as usize)
            .collect::<String>()
    };
    let mut app = mid_scan_after(&[], true);
    app.set_phase(SourceId::pacman(), Phase::Reading(812));
    app.set_phase(SourceId::flatpak(), Phase::Measuring(8, 23));
    let row = status(&app, 120, "pacman");
    assert!(row.contains("read 812/1840"), "{row}");
    let row = status(&app, 120, "flatpak");
    assert!(row.contains("sizes 8/23"), "{row}");
    // Too narrow for the whole number: the word alone, at every width.
    app.set_phase(SourceId::pacman(), Phase::Reading(1234));
    for width in 60..130 {
        let row = status(&app, width, "pacman");
        assert!(
            !row.contains("read") || row.contains("read 1234/1840"),
            "cut at {width}: {row}"
        );
    }
    // More than last time: the old total is wrong, so it goes.
    app.set_phase(SourceId::pacman(), Phase::Reading(1841));
    let row = status(&app, 120, "pacman");
    assert!(row.contains("read 1841 "), "{row}");
    app.set_phase(SourceId::pacman(), Phase::Checking);
    assert!(status(&app, 120, "pacman").contains("checking"));
    // With a time from the last scan it says about how long, and stops
    // saying it once this check takes longer.
    let mut timed = app.scan().clone();
    timed.check_ms = [("pacman".to_string(), 1600)].into();
    let mut app = App::new(timed.clone(), Theme::none(), AppOptions::test());
    app.set_scanning(true);
    app.set_phase(SourceId::pacman(), Phase::Checking);
    assert!(status(&app, 120, "pacman").contains("checking ~2s"));
    timed.check_ms = [("pacman".to_string(), 0)].into();
    let mut app = App::new(timed, Theme::none(), AppOptions::test());
    app.set_scanning(true);
    app.set_phase(SourceId::pacman(), Phase::Checking);
    let row = status(&app, 120, "pacman");
    assert!(row.contains("checking") && !row.contains('~'), "{row}");
    // A new scan starts without the last one's phases.
    app.set_scanning(true);
    assert!(status(&app, 120, "pacman").contains("scanning"));
}

#[test]
fn half_an_answer_is_neither_shown_nor_added_up() {
    // The AUR's updates land before pacman's package list does, and every
    // later partial brings them again.
    let mut full = scan_with(vec![upd("timr-bin", "1", "2", SourceId::aur())]);
    full.packages = vec![pkg("timr-bin", SourceId::aur())];
    for source in full.sources.iter_mut() {
        source.available = true;
    }
    let mut partial = full.clone();
    partial.packages.clear();
    for source in partial.sources.iter_mut() {
        source.last_scanned = None;
    }
    let aur = |app: &App| {
        let row = app.rows().into_iter().find(|r| r.id == "aur").expect("row");
        (row.installed, row.updates)
    };
    let mut empty = partial.clone();
    empty.updates.clear();
    let mut app = App::new(empty, Theme::none(), AppOptions::test());
    for _ in 0..3 {
        app.replace_scan_partial(partial.clone());
        assert_eq!(aur(&app), (None, None), "first scan");
    }
    let mut app = App::new(full, Theme::none(), AppOptions::test());
    for _ in 0..3 {
        app.replace_scan_partial(partial.clone());
        assert_eq!(aur(&app), (Some(1), Some(1)), "the last scan's");
    }
}

#[test]
fn a_lane_still_out_shows_an_estimate_and_the_one_that_landed_shows_truth() {
    let app = mid_scan_after(&[SourceId::pacman()], false);
    let rows = app.rows();

    let flatpak = rows.iter().find(|r| r.id == "flatpak").expect("row");
    assert!(flatpak.stale, "its lane is still out");
    assert!(
        flatpak.installed.is_some(),
        "and it has a previous number to climb toward"
    );

    let text = render(&app, 88, 10);
    let row = text
        .lines()
        .find(|l| l.contains(" flatpak"))
        .expect("flatpak row");
    assert!(row.contains("scanning"), "its lane is still out:\n{row}");

    // The source that did report reads as settled, with its real count.
    let pacman = rows.iter().find(|r| r.id == "pacman").expect("row");
    assert!(!pacman.stale, "this one reported");
    assert_eq!(pacman.installed, Some(2), "and shows what it found");
    let row = text
        .lines()
        .find(|l| l.contains(" pacman"))
        .expect("pacman row");
    assert!(!row.contains("scanning"), "and no longer waiting:\n{row}");
}

#[test]
fn a_scan_that_dies_leaves_its_rows_saying_so() {
    // The bug: `fail` stopped the scan, every row went green, and last
    // scan's numbers sat there looking like this run's answer.
    let mut app = mid_scan_after(&[SourceId::pacman()], false);
    app.fail_scan();
    assert!(!app.is_scanning(), "the scan is over");

    let rows = app.rows();
    let reported = rows.iter().find(|r| r.id == "pacman").expect("row");
    assert!(!reported.stale, "this one did report before the failure");

    let never = rows.iter().find(|r| r.id == "flatpak").expect("row");
    assert!(never.stale, "this one never did, and still has not");

    let text = render(&app, 88, 10);
    let row = text
        .lines()
        .find(|l| l.contains(" flatpak"))
        .expect("flatpak row");
    assert!(
        row.contains("unchecked"),
        "a dead scan must not leave a green ok on old numbers:\n{row}"
    );
    assert!(!row.contains("ok"), "{row}");
}

#[test]
fn a_cold_start_has_nothing_to_carry() {
    // No previous scan behind this one: `last` cannot invent a number.
    let mut app = App::new(
        crate::model::ScanResult::empty(),
        Theme::none(),
        AppOptions::test(),
    );
    let mut partial = scan_with(Vec::new());
    for source in partial.sources.iter_mut() {
        source.last_scanned = None;
    }
    partial.packages.clear();
    app.replace_scan_partial(partial);
    assert!(
        app.rows().iter().all(|r| r.installed.is_none() && !r.stale),
        "nothing was measured before, so nothing is shown"
    );
}

#[test]
fn a_source_that_has_reported_shows_its_numbers_while_others_are_out() {
    let app = mid_scan(&[SourceId::pacman()]);
    let rows = app.rows();
    let pacman = rows.iter().find(|r| r.id == "pacman").expect("pacman row");
    assert_eq!(pacman.installed, Some(2), "its own lane is complete");
    assert_eq!(pacman.updates, Some(1));
    let flatpak = rows
        .iter()
        .find(|r| r.id == "flatpak")
        .expect("flatpak row");
    assert_eq!(flatpak.installed, None, "still out");
    assert_eq!(flatpak.updates, None);
    assert!(app.source_counted(&SourceId::pacman()));
    assert!(!app.source_counted(&SourceId::flatpak()));
    assert!(!app.scan_settled(), "the scan is still running");
}

#[test]
fn a_settled_scan_shows_every_number_including_the_zeroes() {
    let app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    assert!(app.scan_settled());
    assert!(
        app.rows().iter().all(|r| r.installed.is_some()),
        "nothing is pending once the scan is done"
    );
}

// --- history screen (#8) ---

const HISTORY_LOG: &str = "\
[2026-09-01T18:30:00+0530] [ALPM] transaction started
[2026-09-01T18:30:01+0530] [ALPM] upgraded zsh (5.9-1 -> 5.9-2)
[2026-09-03T22:01:00+0530] [ALPM] transaction started
[2026-09-03T22:01:01+0530] [ALPM] upgraded firefox (151.0.4-1 -> 151.0.5-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p1 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p2 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p3 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p4 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p5 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p6 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p7 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:02+0530] [ALPM] upgraded p8 (1.0-1 -> 2.0-1)
[2026-09-03T22:01:03+0530] [ALPM] installed ttf-fira-code (2.0-1)
[2026-09-03T22:01:04+0530] [ALPM] removed obsolete-thing (1.0-1)
[2026-09-03T22:01:05+0530] [ALPM] transaction completed
";

fn history_app() -> App {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.set_history(HISTORY_LOG);
    app.open_history();
    app
}

#[test]
fn the_key_list_names_the_history_screen() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.toggle_help();
    let text = render(&app, 160, 40);
    let words: Vec<&str> = text.split_whitespace().collect();
    assert!(words.windows(2).any(|w| w == ["H", "history"]), "{text}");
}

#[test]
fn history_lists_transactions_newest_first_with_their_counts() {
    let app = history_app();
    assert!(
        render(&app, 80, 24)
            .lines()
            .any(|l| l.trim_end_matches(['|', ' ', '│']).ends_with("pacman only"))
    );
    let text = render(&app, 130, 20);
    assert!(text.contains("2 runs"), "title count:\n{text}");
    assert!(text.contains("2026-09-03 22:01"), "{text}");
    assert!(text.contains("2026-09-01 18:30"), "{text}");
    assert!(text.contains("^9 +1 -1"), "removals must fit:\n{text}");
    assert!(
        text.contains("pacman only"),
        "the flatpak caveat belongs on screen:\n{text}"
    );
}

#[test]
fn history_title_counts_runs_when_one_run_has_two_transactions() {
    let log = "[2026-09-07T19:57:50+0530] [ALPM] transaction started\n\
[2026-09-07T19:57:51+0530] [ALPM] upgraded vlc (1 -> 2)\n\
[2026-09-07T19:57:52+0530] [ALPM] transaction completed\n\
[2026-09-07T19:58:48+0530] [ALPM] transaction started\n\
[2026-09-07T19:58:49+0530] [ALPM] installed helper (1)\n\
[2026-09-07T19:58:50+0530] [ALPM] transaction completed\n";
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.set_history(log);
    app.open_history();
    let text = render(&app, 110, 24);
    assert!(text.contains("history   1 run"), "{text}");
    assert!(text.contains("^1 +1"), "{text}");
}

#[test]
fn the_detail_pane_groups_the_selection_with_removals_first() {
    let app = history_app();
    let text = render(&app, 100, 20);
    let removed = text.find("removed (1)").expect("removed group");
    let upgraded = text.find("upgraded (9)").expect("upgraded group");
    assert!(
        removed < upgraded,
        "a removal must not sit below the upgrades:\n{text}"
    );
    assert!(text.contains("obsolete-thing"), "{text}");
    assert!(text.contains("151.0.4-1"), "version delta missing:\n{text}");
}

#[test]
fn the_detail_pane_follows_the_transaction_cursor() {
    let mut app = history_app();
    app.on_next();
    let text = render(&app, 100, 20);
    assert!(text.contains("zsh"), "second transaction:\n{text}");
    assert!(
        !text.contains("obsolete-thing"),
        "the first transaction leaked:\n{text}"
    );
}

#[test]
fn a_taller_list_than_the_pane_scrolls_and_says_how_much_is_hidden() {
    let mut app = history_app();
    app.focus_right();
    // 14 detail rows (3 headings + 11 packages) in a shorter pane.
    let text = render(&app, 100, 16);
    assert!(text.contains("more"), "hidden-row marker missing:\n{text}");
    app.on_next();
    let scrolled = render(&app, 100, 16);
    assert!(
        !scrolled.contains("removed (1)"),
        "the first row should have scrolled off:\n{scrolled}"
    );
}

#[test]
fn a_helper_run_is_one_row_and_says_what_it_grouped() {
    // paru installs each package it builds with its own `pacman -U`.
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.set_history(
        "\
[2026-09-07T20:01:51+0530] [ALPM] transaction started
[2026-09-07T20:01:52+0530] [ALPM] upgraded antigravity (2.11.0-1 -> 2.12.2-1)
[2026-09-07T20:01:52+0530] [ALPM] transaction completed
[2026-09-07T20:02:04+0530] [ALPM] transaction started
[2026-09-07T20:02:05+0530] [ALPM] upgraded pikaur (1.33.3-1 -> 1.34-1)
[2026-09-07T20:02:05+0530] [ALPM] transaction completed
[2026-09-07T20:03:28+0530] [ALPM] transaction started
[2026-09-07T20:03:29+0530] [ALPM] upgraded t3code-bin (0.0.38-1 -> 0.0.39-1)
[2026-09-07T20:03:29+0530] [ALPM] transaction completed
",
    );
    app.open_history();
    let text = render(&app, 110, 20);
    assert!(text.contains("^3"), "one row for the run:\n{text}");
    assert!(
        text.contains("3 transactions, ending 20:03"),
        "the grouping must say what it grouped:\n{text}"
    );
    assert!(text.contains("antigravity"), "{text}");
    assert!(text.contains("t3code-bin"), "{text}");
}

#[test]
fn an_interrupted_transaction_leads_with_its_marker() {
    let mut app = history_app();
    app.on_next();
    let text = render(&app, 100, 20);
    assert!(
        text.contains("! did not complete"),
        "the marker must survive a narrow pane:\n{text}"
    );
}

#[test]
fn an_unreadable_log_says_so_rather_than_drawing_an_empty_list() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.open_history(); // nothing seeded
    let text = render(&app, 100, 20);
    assert!(text.contains("nothing in the pacman log"), "{text}");
}

// --- inline exec console + log viewer ---
#[test]
fn dashboard_live_view_fits_small_screens_and_uses_ascii_without_color() {
    let mut app = pkg_app();
    app.back_packages();
    app.start_update(21, 76, &app.update_plan(), ExecKind::Update);
    let d = app.dashboard_mut().unwrap();
    d.status("0 running\n", vec![]);
    d.feed(b":: Starting full system upgrade...\r\n:: Retrieving packages...\r\n Total (1/4)  4 MiB  1 MiB/s 00:12 [---] 25%\r\n");
    for (width, height) in [(10, 5), (40, 10), (65, 15), (80, 24), (130, 44)] {
        let text = render(&app, width, height);
        assert!(text.is_ascii(), "{text}");
        if width >= 80 {
            assert!(
                text.contains("25%")
                    && text.contains("F4 terminal")
                    && text.contains("Step")
                    && text.contains("Pacman phases")
                    && source_row(&text, "pacman").contains("running"),
                "{text}"
            );
        }
    }
}

/// paru gets Pac-Man too: what it is on, how far, and a glimpse of its
/// output without curl's table. A source beside it gets a small one.
#[test]
fn a_tool_that_is_not_pacman_shows_its_step_and_bar() {
    use crate::tui::dashboard::Lane;
    for theme in [Theme::dark(), Theme::none()] {
        let mut app = App::new(scan_with(vec![]), theme, AppOptions::test());
        app.start_update(40, 126, &app.update_plan(), ExecKind::Update);
        let d = app.dashboard_mut().unwrap();
        let lane = |id: SourceId| Lane {
            name: id.to_string(),
            source_id: id,
            command: "tool".into(),
            pacman: false,
            start: None,
            result: None,
            last: String::new(),
            work: Default::default(),
        };
        d.lanes = vec![lane(SourceId::aur()), lane(SourceId::cargo())];
        let last = "    Building [=====>     ] 30/60: serde".to_string();
        d.status("0 running\n1 background\n", vec![(1, last)]);
        app.exec_feed(b"==> Making package: zen 1.13-1 (today)\r\n==> Retrieving sources...\r\n");
        app.exec_feed(b"  % Total    % Received % Xferd  Average Speed\r\n");
        app.exec_feed(
            b"\r 49 57.21M  49 28.59M   0      0 28.07M      0   00:02   00:01   00:01 28.07M",
        );
        let text = render(&app, 130, 44);
        for want in [
            "zen 1.13-1   Download",
            " 49%  ",
            "28.59M / 57.21M   28.07M/s",
            "==> Retrieving sources...",
            "50%",
        ] {
            assert!(text.contains(want), "no {want}:\n{text}");
        }
        assert!(!text.contains("% Received"), "{text}");
        let pac = if app.theme.colored() {
            ['ᗧ', '●']
        } else {
            ['C', 'c']
        };
        let row = text.lines().find(|l| l.contains(" 49%  ")).unwrap();
        assert!(row.contains(pac), "{row}");
    }
}

#[test]
fn a_meter_wider_than_the_terminal_still_moves() {
    let mut app = App::new(scan_with(vec![]), Theme::dark(), AppOptions::test());
    app.start_update(24, 60, &app.update_plan(), ExecKind::Update);
    let d = app.dashboard_mut().unwrap();
    d.lanes.truncate(1);
    d.lanes[0].pacman = false;
    d.status("0 running\n", vec![]);
    app.exec_feed(b"==> Making package: zen 1.13-1 (today)\r\n==> Retrieving sources...\r\n");
    for pct in [1, 2, 49] {
        let row = format!(
            "\r {pct:>2} 57.21M  {pct:>2} 28.59M   0      0 28.07M      0   00:02   00:01   00:01 28.07M"
        );
        app.exec_feed(row.as_bytes());
    }
    let text = render(&app, 80, 24);
    assert!(text.contains(" 49%  "), "{text}");
    assert!(!text.contains("00:02"), "{text}");
}

/// pacman is done, so its phases are, while the next tool runs.
#[test]
fn no_phase_stays_open_after_pacman() {
    let mut app = pkg_app();
    app.back_packages();
    app.start_update(40, 126, &app.update_plan(), ExecKind::Update);
    let d = app.dashboard_mut().unwrap();
    d.status("0 running\n", vec![]);
    d.feed(b":: Running post-transaction hooks...\r\n(1/2) Arming ConditionNeedsUpdate...\r\n");
    let hooks = |app: &App| {
        let text = render(app, 130, 44);
        text.lines()
            .find(|l| l.contains("Post-hooks "))
            .unwrap()
            .to_string()
    };
    assert!(!hooks(&app).contains("done"), "{}", hooks(&app));
    app.dashboard_mut().unwrap().status("0 0\n", vec![]);
    assert!(hooks(&app).contains("done"), "{}", hooks(&app));
}

/// sudo, pacman and any other tool ask in one place, in one way.
#[test]
fn a_wide_answer_wraps_by_columns() {
    let mut parser = vt100::Parser::new(5, 80, 0);
    parser.process("Name: 漢字漢字".as_bytes());
    let plan = crate::model::ActionPlan { steps: vec![] };
    let d = crate::tui::dashboard::Dashboard::new(&plan, &scan_with(vec![]), 80, None);
    let rows = question_rows(&Theme::none(), &d, parser.screen(), 11);
    assert!(rows.iter().all(|r| r.width() <= 11), "{rows:?}");
    let text: String = rows.iter().map(|r| r.to_string()).collect();
    assert_eq!(text.trim_end(), "Name: 漢字漢字");
}

#[test]
fn every_question_is_asked_beside_the_sources() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = pkg_app();
    app.back_packages();
    app.start_update(21, 76, &app.update_plan(), ExecKind::Update);
    let quiet = || std::time::Instant::now() + crate::executor::full_auto::QUIET;
    let asked = |app: &App, who: &str, line: &str, enter: &str| {
        for (width, height) in [(65, 15), (80, 24), (130, 44)] {
            let text = render(app, width, height);
            assert!(text.contains(&format!("[{who}: input needed]")), "{text}");
            assert!(text.contains(line), "{text}");
            assert!(text.contains(&format!("enter {enter}")), "{text}");
            assert_eq!(text.contains("Inst."), width >= 78, "{text}");
        }
    };
    app.dashboard_mut().unwrap().prime = true;
    app.exec_feed(b"[sudo] password for me: ");
    assert!(!render(&app, 110, 30).contains("password for me:"));
    app.check_prompt(quiet());
    asked(&app, "sudo", "password for me:  ", "submit");
    let d = app.dashboard_mut().unwrap();
    for code in [KeyCode::Char('a'), KeyCode::Char('b'), KeyCode::Backspace] {
        d.count_hidden(KeyEvent::from(code));
    }
    asked(&app, "sudo", "password for me: *  ", "submit");
    let d = app.dashboard_mut().unwrap();
    d.count_hidden(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    asked(&app, "sudo", "password for me:  ", "submit");

    let plan = b"\r\n:: Starting full system upgrade...\r\nPackage (1)  Old Version  New Version  Net Change  Download Size\r\nextra/one 1 2 0.10 MiB 3.50 MiB\r\n:: Proceed with installation? [Y/n] ";
    let d = app.dashboard_mut().unwrap();
    d.prime = false;
    d.status("0 running\n", vec![]);
    d.feed(plan);
    app.exec_feed(plan);
    app.check_prompt(quiet());
    asked(&app, "pacman", ":: Proceed with installation? [Y/n]", "yes");
    assert!(render(&app, 130, 44).contains("3.50 MiB"));
    app.exec_feed(b"n");
    asked(&app, "pacman", "[Y/n] n", "submit");

    app.dashboard_mut().unwrap().status("0 0\n", vec![]);
    app.exec_feed(b"\r\n:: Remove make dependencies? [y/N]: ");
    app.check_prompt(quiet());
    for (width, height) in [(65, 15), (130, 44)] {
        let text = render(&app, width, height);
        assert!(text.contains("[input needed]"), "nobody's step: {text}");
        assert!(text.contains("dependencies? [y/N]:"), "{text}");
        assert!(text.contains("enter no"), "{text}");
    }
}

/// The last package must be reachable, big title or not.
#[test]
fn the_plan_scrolls_to_its_last_package() {
    let mut app = pkg_app();
    app.back_packages();
    app.start_update(40, 126, &app.update_plan(), ExecKind::Update);
    let mut plan = String::from(
        ":: Starting full system upgrade...\r\nPackage (60)  Old Version  New Version\r\n",
    );
    for i in 0..60 {
        plan += &format!("extra/pkg{i:02} 1 2 0 MiB\r\n");
    }
    plan += ":: Proceed with installation? [Y/n] ";
    let d = app.dashboard_mut().unwrap();
    d.status("0 running\n", vec![]);
    d.feed(plan.as_bytes());
    app.exec_feed(plan.as_bytes());
    app.check_prompt(std::time::Instant::now() + crate::executor::full_auto::QUIET);
    for theme in [Theme::none(), Theme::dark()] {
        app.theme = theme;
        for (width, height) in [(65, 15), (80, 24), (130, 44)] {
            let rows = plan_rows(Rect::new(0, 0, width, height), &app);
            let d = app.dashboard_mut().unwrap();
            d.offset = 0;
            d.scroll(500, rows);
            assert!(render(&app, width, height).contains("pkg59"));
            app.dashboard_mut().unwrap().scroll(-500, rows);
            assert!(render(&app, width, height).contains("pkg00"));
        }
    }
}

#[test]
fn the_console_says_when_it_is_a_rebuild() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.start_exec(10, 40, ExecKind::Rebuild);
    let text = render(&app, 90, 20);
    assert!(text.contains("rebuilding"), "{text}");
    assert!(!text.contains("updating"), "{text}");
}

#[test]
fn progress_follows_the_console_and_never_claims_done_while_running() {
    let mut app = pkg_app();
    app.back_packages();
    app.start_exec(21, 76, ExecKind::Update);
    app.exec_progress(2, 3);
    assert!(render(&app, 80, 24).contains("2/3 steps"));
    app.hide_exec();
    assert!(render(&app, 80, 24).contains("2/3 steps"));
    app.exec_progress(3, 3);
    assert!(!render(&app, 80, 24).contains(" steps"));
}

#[test]
fn exec_console_renders_the_vt100_screen_and_swaps_footer_when_done() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    let (rows, cols) = exec_pty_size(90, 20);
    app.start_exec(rows, cols, ExecKind::Update);
    app.exec_feed(b"\x1b[1m:: sudo pacman -Syu\x1b[0m\r\n");
    for i in 0..40 {
        app.exec_feed(format!("downloading package {i}\r\n").as_bytes());
    }
    let text = render(&app, 90, 20);
    assert!(text.contains("updating"), "title missing:\n{text}");
    // The vt100 screen keeps only what a terminal would: the tail.
    assert!(
        text.contains("downloading package 39"),
        "not tailing:\n{text}"
    );
    assert!(
        !text.contains("downloading package 0\n"),
        "old lines should scroll away"
    );
    assert!(
        text.contains("pass through"),
        "running footer missing:\n{text}"
    );

    app.exec_finish(crate::executor::ExecutionReport {
        steps: Vec::new(),
        log_path: PathBuf::from("/tmp/x.log"),
    });
    let text = render(&app, 90, 20);
    assert!(text.contains("update finished"), "{text}");
    assert!(text.contains("back to the dashboard"), "{text}");
}

#[test]
fn exec_console_honors_carriage_return_progress_lines() {
    // pacman redraws progress with bare \r — a real terminal overwrites
    // the line, and so must the console.
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    app.start_exec(10, 40, ExecKind::Update);
    app.exec_feed(b"progress:  10%\rprogress: 100%\r\n");
    let text = render(&app, 60, 14);
    assert!(text.contains("progress: 100%"), "{text}");
    assert!(
        !text.contains("10%"),
        "stale progress not overwritten:\n{text}"
    );
}

#[test]
fn exec_pty_size_mirrors_the_console_layout() {
    assert_eq!(exec_pty_size(90, 20), (17, 86));
    // Degenerate terminals clamp instead of underflowing.
    assert_eq!(exec_pty_size(4, 2), (2, 20));
}

#[test]
fn log_viewer_scrolls_and_shows_position() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    let text: String = (0..60)
        .map(|i| format!("[2026-07-06 INFO] line {i}\n"))
        .collect();
    app.open_log(text);
    let rendered = render(&app, 90, 20);
    assert!(rendered.contains("update log"), "{rendered}");
    assert!(
        rendered.contains("line 59"),
        "latest line missing:\n{rendered}"
    );
    assert!(
        !rendered.contains("line 0 "),
        "opened at oldest line:\n{rendered}"
    );

    app.log_scroll(-30);
    let rendered = render(&app, 90, 20);
    assert!(
        rendered.contains("line 20"),
        "did not scroll up:\n{rendered}"
    );
    assert!(rendered.contains("more"), "position missing:\n{rendered}");
}

/// The whole prompt can be read before it is copied: long lines go on in
/// the next row, and the last row is reachable.
#[test]
fn the_ai_prompt_shows_every_character_it_would_copy() {
    let mut app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
    let text = format!("{}END\n{}日本LAST", "x".repeat(200), "short\n".repeat(40));
    app.prompt = Some(crate::tui::app::PromptView {
        text: text.clone(),
        top: 0,
        copied: false,
    });
    assert_eq!(app.input_mode(), crate::tui::app::InputMode::Prompt);
    let area = Rect::new(0, 0, 80, 20);
    let (rows, limit) = prompt_rows(&text, page_areas(area, &app.theme).0);
    assert_eq!(rows.concat(), text.replace('\n', ""));
    let shown = render(&app, 80, 20);
    assert!(
        shown.contains("nothing is sent") && shown.contains("END"),
        "{shown}"
    );
    assert!(
        shown.contains("y copy") && shown.contains("more"),
        "{shown}"
    );
    if let Some(view) = &mut app.prompt {
        (view.top, view.copied) = (limit, true);
    }
    let shown = render(&app, 80, 20);
    assert!(shown.contains("LAST"), "{shown}");
    assert!(
        shown.contains("paclens transcript --prompt | wl-copy"),
        "{shown}"
    );
}

// --- startup splash ---
#[test]
fn cold_start_scanning_draws_the_splash_with_a_spinner() {
    // Scanning + no sources yet = the splash owns the whole frame.
    let mut s = scan_with(Vec::new());
    s.sources.clear();
    s.packages.clear();
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.set_scanning(true);
    app.tick();
    let text = render(&app, 70, 12);
    assert!(text.contains("checking for updates"), "{text}");
    assert!(!text.contains("Inst."), "dashboard leaked in:\n{text}");
}

#[test]
fn dashboard_scanning_line_carries_the_spinner_glyph() {
    let mut app = App::new(
        scan_with(vec![upd("linux", "1", "2", SourceId::pacman())]),
        Theme::none(),
        AppOptions::test(),
    );
    app.set_scanning(true);
    let text = render(&app, 70, 14);
    // ASCII spinner frame 0 is "|".
    assert!(text.contains("| checking for updates"), "{text}");
}
#[test]
fn empty_storage_has_no_detail_action() {
    let mut empty = scan_with(vec![]);
    empty.packages.clear();
    let mut app = App::new(empty, Theme::none(), AppOptions::test());
    app.open_storage();
    app.toggle_why();
    let text = render(&app, 76, 24);
    assert!(
        text.contains("No sizes recorded") && !text.contains("details") && !text.contains("select"),
        "{text}"
    );
    assert!(!app.storage_detail);
    app.back_storage();
    assert_eq!(app.screen(), Screen::Dashboard);
}
#[test]
fn storage_at_eighty_columns_ranks_and_drills_down() {
    let mut a = pkg_app();
    a.open_storage();
    let text = render(&a, 80, 16);
    assert!(
        text.contains("228.88 MiB") && text.contains("###") && text.contains("unknown"),
        "{text}"
    );
    assert!(text.find("firefox").unwrap() < text.find("glibc").unwrap());
    a.on_next();
    a.toggle_why();
    let detail = render(&a, 80, 16);
    assert!(detail.contains("Inclusive estimate: 47.68 MiB"));
    assert!(
        text.contains("1 of 3") && detail.contains("2 of 3") && detail.contains("hide details"),
        "{detail}"
    );
    a.back_storage();
    assert!(!a.storage_detail);
    a.back_storage();
    assert_eq!(a.screen(), Screen::Dashboard);
}
#[test]
fn storage_mixes_bytes_without_adding_reclaimable() {
    let mut s = pkg_scan();
    s.cache_sizes.pacman_cache_bytes = Some(300_000_000);
    s.cache_sizes.pacman_cache_reclaimable_bytes = Some(0);
    s.cache_sizes.aur_cache_bytes = Some(55_000_000);
    s.flatpak_profile_sizes
        .insert("org.test".into(), 80_000_000);
    let mut a = App::new(s, Theme::none(), AppOptions::test());
    a.open_storage();
    let text = render(&a, 80, 16);
    assert!(text.contains("pacman cache (0 B reclaimable)"), "{text}");
    assert_eq!(a.storage.len(), 6);
    assert!(a.storage[2].label.contains("org.test"));
    assert!(a.storage[3].label.contains("AUR"));
}
#[test]
fn command_overlaps_show_external_winner_without_migration() {
    use crate::analyzer::shadows::{Copy, Shadow};
    let mut s = overlap_scan();
    s.shadows.push(Shadow {
        bin: "rg".into(),
        runs_dir: Some("/custom".into()),
        copies: [("pacman", "/usr/bin"), ("cargo", "/home/u/.cargo/bin")]
            .map(|(source, dir)| Copy {
                source: source.into(),
                dir: dir.into(),
                package: None,
                on_path: true,
            })
            .to_vec(),
    });
    let mut only = scan_with(vec![]);
    only.shadows = s.shadows.clone();
    let mut view = App::new(only, Theme::none(), AppOptions::test());
    let dash = render(&view, 80, 24);
    assert!(
        dash.lines()
            .any(|l| l.contains("1 command ") && l.contains(" o "))
            && !dash.contains("overlaps"),
        "{dash}"
    );
    view.open_overlaps();
    let text = render(&view, 80, 24);
    assert!(
        text.contains("Runs first") && text.contains("Copies") && text.contains("external"),
        "{text}"
    );
    let mut many = s.clone();
    many.shadows = vec![s.shadows[0].clone(); 73];
    let dash = render(&App::new(many, Theme::none(), AppOptions::test()), 80, 24);
    assert_eq!(dash.matches("duplicates").count(), 1, "{dash}");
    assert!(dash.contains("73 commands "), "{dash}");
    let mut a = App::new(s, Theme::none(), AppOptions::test());
    a.open_overlaps();
    for _ in 0..a.overlaps().len() {
        a.on_next();
    }
    a.toggle_why();
    assert!(a.migration_report().is_none() && !a.is_migrate_open());
    let text = render(&a, 100, 22);
    assert!(
        text.contains("PATH winner: /custom/rg")
            && text.contains("cargo")
            && text.contains("/usr/bin/rg"),
        "{text}"
    );
    let mut s = a.scan().clone();
    s.shadows[0].runs_dir = Some("/usr/bin".into());
    a.replace_scan(s);
    assert!(render(&a, 100, 22).contains("PATH winner: pacman"));
}
#[test]
fn settled_unchecked_aur_has_no_numbers() {
    let mut s = scan_with(vec![]);
    let aur = s
        .sources
        .iter_mut()
        .find(|s| s.id == SourceId::aur())
        .unwrap();
    aur.available = true;
    aur.last_scanned = None;
    let a = App::new(s, Theme::none(), AppOptions::test());
    let rows = a.rows();
    let row = rows.iter().find(|r| r.id == "aur").unwrap();
    assert_eq!((row.installed, row.updates), (None, None));
    let text = render(&a, 130, 30);
    assert!(
        text.contains("unchecked") && !text.contains("up to date"),
        "{text}"
    );
}
#[test]
fn graphless_pane_hides_history_and_breakage_claims() {
    let mut s = pkg_scan();
    s.sources[0].kind = crate::model::SourceKind::Pipx;
    s.sources[0].id = SourceId::pipx();
    s.packages[0].source_id = SourceId::pipx();
    let mut a = App::new(s, Theme::none(), AppOptions::test());
    a.open_packages();
    let lines = why_pane_lines(
        &a.why_report().unwrap(),
        &a.theme,
        false,
        Some("unrelated".into()),
        78,
    );
    let text = lines.iter().map(ToString::to_string).collect::<String>();
    assert!(
        text.contains("reverse dependencies unavailable")
            && !text.contains("nothing")
            && !text.contains("unrelated"),
        "{text}"
    );
}
#[test]
fn storage_shows_flatpak_branch_and_scope() {
    let mut s = scan_with(vec![]);
    let mut fp = pkg("org.test", SourceId::flatpak());
    fp.flatpak_ref = Some("org.test/x86_64/beta".into());
    fp.scope = Some(crate::model::FlatpakScope::User);
    s.packages = vec![fp];
    let mut a = App::new(s, Theme::none(), AppOptions::test());
    a.open_storage();
    a.toggle_why();
    let text = render(&a, 80, 16);
    assert!(text.contains("user org.test/x86_64/beta"), "{text}");
}

/// A popup steps in front of the screen it belongs to, never instead of it.
#[test]
fn popups_leave_the_screen_behind_them_in_sight() {
    let mut app = pkg_app();
    app.toggle_help();
    let text = render(&app, 140, 40);
    assert!(
        text.contains("Keys") && text.contains("[Packages]"),
        "{text}"
    );
}

/// Every screen has the same head and foot, so nothing jumps between them.
#[test]
fn every_screen_shares_the_frame() {
    let mut app = App::new(scan_with(Vec::new()), Theme::dark(), AppOptions::test());
    let mut screens = vec![render(&app, 100, 34)];
    app.open_cleanup();
    screens.push(render(&app, 100, 34));
    app.open_storage();
    screens.push(render(&app, 100, 34));
    app.open_history();
    screens.push(render(&app, 100, 34));
    app.open_overlaps();
    screens.push(render(&app, 100, 34));
    for text in screens {
        let rows: Vec<&str> = text.lines().collect();
        assert!(rows[1].contains(WORDMARK[0]) && rows[2].contains(WORDMARK[1]));
        assert!(rows[33].starts_with(' ') && rows[33].len() > 5, "{text}");
    }
}

#[test]
fn a_command_with_wide_signs_is_wrapped_not_cut() {
    for sign in ["\u{2764}\u{fe0f}", "\u{6f22}", "\u{1f468}\u{200d}\u{1f469}"] {
        for pad in 28..60 {
            let mut plan = crate::model::ActionPlan { steps: Vec::new() };
            plan.steps.push(crate::model::ActionStep {
                source_id: SourceId::cargo(),
                kind: crate::model::ActionKind::Update,
                targets: vec![],
                command: vec!["echo".into(), format!("{}{sign}", "a".repeat(pad))],
                label: "x".into(),
                privileged: false,
                interactive: false,
                pacman_db: false,
                after: None,
            });
            let app = App::new(scan_with(Vec::new()), Theme::none(), AppOptions::test());
            let (lines, whole) =
                super::dashboard::command_lines(Rect::new(0, 0, 56, 13), &app, &plan);
            assert!(
                whole && lines.iter().all(|l| l.width() <= 56),
                "{sign} {pad}"
            );
        }
    }
}

#[test]
fn old_numbers_say_how_old_while_checking_and_when_that_failed() {
    let mut scan = scan_with(Vec::new());
    scan.scanned_at = chrono::Utc::now() - chrono::TimeDelta::days(1);
    let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
    app.replace_scan(scan.clone());
    app.set_scanning(true);
    assert!(render(&app, 110, 26).contains("1 day ago"));
    // A lane landing does not make the rest new.
    scan.scanned_at = chrono::Utc::now();
    app.replace_scan_partial(scan);
    assert!(render(&app, 110, 26).contains("1 day ago"));
    app.fail_scan();
    assert!(render(&app, 110, 26).contains("check failed"));
}

#[test]
fn removing_the_source_shows_why_with_the_command() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.toggle_why();
    if app.migration_report().unwrap().direction == crate::model::Direction::ToNative {
        app.flip_migrate_direction();
    }
    app.stage_removal(Some(Ok(crate::tui::app::StagedRemoval {
        report: app.migration_report().unwrap(),
        candidate: app.selected_overlap().unwrap().clone(),
        backup: None,
    })));
    let mut done = report();
    done.steps
        .retain(|s| matches!(s.status, crate::executor::StepStatus::Succeeded));
    app.finish_migration(&done);
    app.armed = Some(app.removal_now().unwrap());
    app.review_key = "R";
    let text = render(&app, 80, 24);
    for part in ["needed by nothing", "likely safe", "pacman -Rns", "R run"] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    // No room for the reason: no run either.
    let text = render(&app, 80, 14);
    assert!(!text.contains("R run"), "{text}");
}
