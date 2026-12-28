use super::*;
use crate::model::{
    CacheSizes, InstallReason, Package, PendingUpdate, SCHEMA_VERSION, Source, SourceId, SourceKind,
};
use crate::tui::theme::Theme;
use chrono::Utc;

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

fn upd(name: &str, source: SourceId) -> PendingUpdate {
    PendingUpdate {
        package_name: name.to_string(),
        current_version: "1".to_string(),
        available_version: "2".to_string(),
        source_id: source,
        size: Default::default(),
    }
}

fn three_sources() -> Vec<Source> {
    vec![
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
        // Third row: a source that is configured but cannot run — no
        // helper on PATH. It used to be flatpak-system, back when a
        // scope was a source of its own.
        Source {
            id: SourceId::aur(),
            kind: SourceKind::Aur,
            available: false,
            last_scanned: None,
            accurate_updates: true,
            scan_error: None,
        },
    ]
}

fn scan_with_sources(sources: Vec<Source>) -> ScanResult {
    ScanResult {
        schema_version: SCHEMA_VERSION,
        scanned_at: Utc::now(),
        sources,
        packages: vec![
            pkg("a", SourceId::pacman()),
            pkg("b", SourceId::pacman()),
            Package {
                scope: Some(crate::model::FlatpakScope::User),
                ..pkg("org.x.App", SourceId::flatpak())
            },
        ],
        updates: vec![upd("a", SourceId::pacman())],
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

fn app() -> App {
    let mut scan = scan_with_sources(three_sources());
    scan.packages.push(pkg("foreign", SourceId::aur()));
    App::new(scan, Theme::none(), AppOptions::test())
}

#[test]
fn only_the_prime_gets_a_field_and_a_pager_always_gets_the_terminal() {
    let mut a = app();
    a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
    let d = a.dashboard_mut().unwrap();
    let prompt = "[sudo] password for user:";
    assert_eq!(d.field(prompt, false), None);
    d.prime = true;
    assert_eq!(d.field(prompt, false), Some(Focus::Password));
    assert_eq!(d.field(prompt, true), None);
    assert_eq!(d.field("Verification code:", false), None);
    d.prime = false;
    a.exec_feed(b"[sudo] password for user: ");
    a.check_prompt(std::time::Instant::now() + full_auto::QUIET);
    assert_eq!(a.input_mode(), InputMode::Live(Focus::Ask), "a tool's own");
    a.toggle_terminal();
    assert_eq!(a.input_mode(), InputMode::Live(Focus::Terminal));
    a.toggle_terminal();
    assert_eq!(a.input_mode(), InputMode::Live(Focus::Ask));
    a.hide_exec();
    assert_eq!(a.input_mode(), InputMode::Dashboard);
    a.show_exec();
    assert_eq!(a.input_mode(), InputMode::Live(Focus::Ask));
    a.exec_feed(b"\x1b[?1049hPKGBUILD");
    a.check_prompt(std::time::Instant::now() + full_auto::QUIET);
    a.exec_feed(b"\r\n");
    a.check_prompt(std::time::Instant::now() + full_auto::QUIET);
    assert_eq!(a.input_mode(), InputMode::Live(Focus::Terminal));
}

#[test]
fn an_answered_question_gives_the_picture_back() {
    let mut a = app();
    a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
    let quiet = || std::time::Instant::now() + full_auto::QUIET;
    let live = |focus| InputMode::Live(focus);
    a.exec_feed(b":: Replace one with two? [Y/n] ");
    a.check_prompt(quiet());
    assert_eq!(a.input_mode(), live(Focus::Ask));
    a.manual_input();
    a.exec_feed(b"y");
    assert_eq!(a.input_mode(), live(Focus::Ask), "enter is still to come");
    // The terminal and back, with an answer half typed.
    a.toggle_terminal();
    a.toggle_terminal();
    assert_eq!(a.input_mode(), live(Focus::Ask));
    a.exec_feed(b"\r\n");
    assert_eq!(a.input_mode(), live(Focus::Watch));
    // less without its own screen: enter scrolls it.
    a.exec_feed(b"line\r\n:");
    a.check_prompt(quiet());
    a.exec_feed(b"\rmore\r\n:");
    assert_eq!(a.input_mode(), live(Focus::Terminal));
    // The next question takes the panel back, and so does plain output.
    a.exec_feed(b"\r\n:: Proceed with installation? [Y/n]: ");
    a.check_prompt(quiet());
    assert_eq!(a.input_mode(), live(Focus::Ask));
    a.exec_feed(b"\r\nline\r\n:");
    a.check_prompt(quiet());
    a.exec_feed(b"\r\nbuilding\r\n");
    a.check_prompt(quiet());
    assert_eq!(a.input_mode(), live(Focus::Watch));
    // Opened by hand: it stays, whatever is asked in it.
    a.toggle_terminal();
    a.exec_feed(b"\r\nRemove make dependencies? [y/N] ");
    a.check_prompt(quiet());
    a.exec_feed(b"n\r\n");
    assert_eq!(a.input_mode(), live(Focus::Terminal));
}

#[test]
fn a_clear_question_takes_keys_at_once_and_full_auto_still_waits() {
    let soon = |a: &App| a.exec().unwrap().quiet_since + CLEAR_QUIET;
    let mut a = app();
    a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
    a.exec_feed(b"\r\n[sudo] password for me: ");
    a.check_prompt(soon(&a));
    assert_eq!(
        a.input_mode(),
        InputMode::Live(Focus::Watch),
        "not ours yet"
    );
    a.dashboard_mut().unwrap().prime = true;
    a.check_prompt(soon(&a));
    assert_eq!(a.input_mode(), InputMode::Live(Focus::Password));
    a.dashboard_mut().unwrap().prime = false;
    for (text, at_once) in [
        ("\r\n:: Import key? [Y/n] ", true),
        ("\r\n:: Proceed with installation? [Y/n]: ", true),
        // No plan behind it yet: it may still arrive.
        ("\r\n:: Proceed with installation? [Y/n] ", false),
        ("\r\nnotes:", false),
    ] {
        a.exec_feed(text.as_bytes());
        a.check_prompt(soon(&a));
        let asking = a.input_mode() == InputMode::Live(Focus::Ask);
        assert_eq!(asking, at_once, "{text}");
    }
    a.auto = true;
    a.exec_feed(b"\r\n:: Proceed with installation? [Y/n]: ");
    assert_eq!(a.check_prompt(soon(&a)), None);
    assert_eq!(a.input_mode(), InputMode::Live(Focus::Watch));
    let quiet = a.exec().unwrap().quiet_since + full_auto::QUIET;
    assert_eq!(a.check_prompt(quiet), Some("paru"));
}

#[test]
fn only_a_complete_live_pacman_plan_accepts_an_inline_answer() {
    let mut a = app();
    a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
    let d = a.dashboard_mut().unwrap();
    d.status("0 running\n1 background\n", vec![(1, "compiling".into())]);
    assert!(d.lanes[0].start.is_some() && d.lanes[1].start.is_some());
    assert_eq!(d.lanes[1].last, "compiling");
    let ask = ":: Proceed with installation? [Y/n]";
    d.feed(b":: Starting full system upgrade...\r\nPackage (2)  Old Version  New Version\r\nextra/one 1 2 0 MiB\r\n:: Proceed with installation? [Y/n] ");
    assert_eq!(d.field(ask, false), None);
    d.feed(b"\r\nextra/two 3 4 0 MiB\r\n:: Proceed with installation? [Y/n] ");
    assert_eq!(d.field(ask, false), Some(Focus::Proceed));
    assert_eq!(d.field("Replace one? [Y/n]", false), None);
    d.status("0 running\n1 background\n0 0\n1 2\n", Vec::new());
    assert_eq!(d.field(ask, false), None);
    assert!(matches!(
        d.lanes[1].result,
        Some(crate::executor::StepStatus::Failed { .. })
    ));
}

/// A list that leaves something out is not the whole plan.
#[test]
fn a_name_list_short_of_its_count_is_not_a_plan() {
    for (list, whole) in [
        ("Packages (2) one-1-1  two-2-1", true),
        ("Packages (2) one-1-1\r\n             two-2-1", true),
        ("Packages (2) one-1-1  old-2-1 [removal]", false),
        (
            "Packages (2) one-1-1\r\n             old-2-1 [removal]",
            false,
        ),
    ] {
        let mut a = app();
        a.start_update(21, 76, &a.update_plan(), ExecKind::Update);
        let d = a.dashboard_mut().unwrap();
        d.status("0 running\n", Vec::new());
        let ask = ":: Proceed with installation? [Y/n]";
        d.feed(format!("{list}\r\n\r\n{ask} ").as_bytes());
        assert_eq!(d.field(ask, false).is_some(), whole, "{list}");
    }
}

/// A question on screen while the user reads older output: the live line
/// decides, in both directions.
#[test]
fn scrolling_back_never_changes_which_question_is_answered() {
    let asks = b":: Proceed with installation? [Y/n] ";
    let mut app = app();
    app.auto = true;
    app.start_exec(5, 80, ExecKind::Update);
    app.exec_feed(b"1\r\n2\r\n");
    app.exec_feed(asks);
    app.exec_feed(b"\r\n4\r\n5\r\n6\r\nworking");
    let row = |app: &App| {
        let screen = app.exec().unwrap().parser.screen();
        screen.rows(0, 80).last().unwrap()
    };
    app.scroll_exec(-2);
    assert_eq!(app.exec().unwrap().parser.screen().scrollback(), 2);
    assert_ne!(row(&app), "working");
    let later = std::time::Instant::now() + std::time::Duration::from_secs(5);
    assert_eq!(app.check_prompt(later), None, "an old question");
    app.exec_feed(b"\r\n");
    app.exec_feed(asks);
    app.scroll_exec(-2);
    let back = app.exec().unwrap().parser.screen().scrollback();
    assert_eq!(app.check_prompt(later), Some("pacman"));
    assert_eq!(app.exec().unwrap().parser.screen().scrollback(), back);
    app.manual_input();
    assert_eq!(app.exec().unwrap().parser.screen().scrollback(), 0);
    // A pager gets keys, the finished run scrolls.
    app.exec_feed(b"\x1b[?1049hPKGBUILD");
    assert_eq!(app.scroll_exec(2), Some(b"\x1b[B\x1b[B".to_vec()));
}

// --- dashboard (unchanged behavior) ---
#[test]
fn shared_pty_prompts_always_stay_manual() {
    let mut app = app();
    for text in [
        "Password:",
        "(END)",
        "\x1b[?1049hPKGBUILD",
        "Review PKGBUILDs? [Y/n]",
        "Proceed? [y/N]",
        "Replace a? [Y/n]",
        "Remove conflicting package? [Y/n]",
        "Import PGP key? [Y/n]",
        "Enter a number (default=1):",
        "Fortfahren? [J/n]",
        "Skip these packages? [Y/n]",
        "Delete corrupted file? [Y/n]",
        "Package (2)\r\ncore/a 1 2\r\n:: Proceed with installation? [Y/n] ",
        "a [removal]\r\n:: Proceed with installation? [Y/n] ",
        "build script\r\n:: Proceed with installation? [Y/n] ",
        "scriptlet\r\n:: Proceed with download? [Y/n] ",
        ":: Proceed with installation? [Y/n] ",
    ] {
        app.start_exec(24, 80, ExecKind::Update);
        app.exec_feed(text.as_bytes());
        let now = app.exec().unwrap().quiet_since;
        app.check_prompt(now);
        assert!(app.exec().unwrap().waiting.is_none());
        let later = now + std::time::Duration::from_secs(1);
        app.check_prompt(later);
        assert!(app.exec().unwrap().waiting.is_some(), "{text}");
        app.exec_feed(b"\x1b[0m");
        assert!(app.exec().unwrap().waiting.is_some());
        app.manual_input();
        app.check_prompt(later);
        assert!(app.exec().unwrap().waiting.is_none());
    }
}

/// Full auto answers one question, once, and hands every other one back
/// (#27, design §3).
#[test]
fn full_auto_answers_only_the_routine_question() {
    let mut app = app();
    let ask = |app: &mut App, text: &str| {
        app.start_exec(24, 80, app.exec_kind);
        app.exec_feed(text.as_bytes());
        let later = app.exec().unwrap().quiet_since + std::time::Duration::from_secs(1);
        (app.check_prompt(later), app.check_prompt(later))
    };
    let pacman = "Packages (1) a-2\r\n\r\n:: Proceed with installation? [Y/n] ";
    assert_eq!(ask(&mut app, pacman), (None, None), "off by default");
    assert!(app.exec().unwrap().waiting.is_some());

    app.auto = true;
    assert_eq!(ask(&mut app, pacman), (Some("pacman"), None));
    let paru = ":: Proceed with installation? [Y/n]: ";
    assert_eq!(ask(&mut app, paru), (Some("paru"), None));
    for text in [
        ":: Replace a with extra/b? [Y/n] ",
        ":: a-1 and b-1 are in conflict. Remove b? [y/N] ",
        ":: Import PGP key 0123, \"A\"? [Y/n] ",
        ":: File a.pkg.tar.zst is corrupted. Do you want to delete it? [Y/n] ",
        ":: Proceed to review? [Y/n]: ",
        "Enter a number (default=1): ",
        "x :: Proceed with installation? [Y/n] ",
        "\x1b[?1049h:: Proceed with installation? [Y/n] ",
        "[sudo] password for a: ",
    ] {
        assert_eq!(ask(&mut app, text), (None, None), "{text}");
        assert!(app.exec().unwrap().waiting.is_some(), "{text}");
    }
    app.exec_kind = ExecKind::Removal;
    assert_eq!(ask(&mut app, pacman), (None, None), "updates only");
}

#[test]
fn a_stopped_full_auto_run_notifies_once_per_question() {
    let mut app = app();
    app.auto = true;
    app.start_exec(24, 80, ExecKind::Update);
    app.exec_feed(b":: Replace a with extra/b? [Y/n] ");
    let at = |app: &App, s| app.exec().unwrap().quiet_since + std::time::Duration::from_secs(s);
    app.check_prompt(at(&app, 1));
    assert!(!app.should_notify(at(&app, 5)), "still likely watching");
    assert!(app.should_notify(at(&app, 11)));
    assert!(!app.should_notify(at(&app, 30)));
    app.exec_feed(b"y\r\n:: Replace c with extra/d? [Y/n] ");
    app.check_prompt(at(&app, 1));
    assert!(app.should_notify(at(&app, 11)), "a new question");
}

#[test]
fn auto_settings_change_the_next_plan_and_name_their_config_keys() {
    let mut app = app();
    app.open_auto();
    assert_eq!(app.input_mode(), InputMode::AutoSettings);
    let before = app.auto_settings();
    for key in [
        AutoKey::Parallel,
        AutoKey::Restarts,
        AutoKey::Sudo,
        AutoKey::Notify,
        AutoKey::Cleanup,
    ] {
        app.auto_key(key);
    }
    let after = app.auto_settings();
    assert_eq!(before[0], after[0], "full auto is untouched");
    for (old, new) in before.iter().zip(&after).skip(1) {
        assert_ne!(old, new);
        // Every one is a real key of the default config.
        let defaults: toml::Table = include_str!("../../../config.default.toml")
            .parse()
            .unwrap();
        assert_eq!(defaults[old.0][old.1], old.2, "{}", old.1);
    }
    assert!(app.opts.update.parallel && app.sudo_interval().is_none());
    assert!(app.opts.update.restarts_itself(false));
    app.auto_key(AutoKey::FullAuto);
    assert_eq!(app.input_mode(), InputMode::AutoWarning, "still warned");
    app.answer_auto_warning(true);
    assert_eq!(app.input_mode(), InputMode::AutoSettings);
    assert_eq!(app.auto_settings()[0].2, true.into());
    app.auto_key(AutoKey::Close);
    assert_eq!(app.input_mode(), InputMode::Dashboard);
}

#[test]
fn full_auto_turns_on_only_through_its_warning() {
    let mut app = app();
    app.toggle_auto();
    assert!(!app.auto() && app.input_mode() == InputMode::AutoWarning);
    app.answer_auto_warning(false);
    assert!(!app.auto() && app.input_mode() == InputMode::Dashboard);
    app.toggle_auto();
    app.answer_auto_warning(true);
    assert!(app.auto());
    app.toggle_auto();
    assert!(!app.auto(), "off needs no warning");
    app.start_exec(24, 80, ExecKind::Update);
    app.toggle_auto();
    assert!(!app.auto_ask(), "not under a run that started without it");
}

#[test]
fn empty_checks_leave_without_moving_the_selected_source_or_its_preview() {
    let mut scan = scan_with_sources(three_sources());
    scan.sources.insert(
        0,
        Source {
            id: SourceId::gobin(),
            kind: SourceKind::GoBin,
            last_scanned: None,
            ..scan.sources[0].clone()
        },
    );
    scan.updates.push(upd("b", SourceId::pacman()));
    let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
    assert_eq!(app.rows()[0].id, "gobin");
    app.on_next();
    app.focus_right();
    app.on_next();
    assert_eq!(app.updates_scroll(), 1);
    scan.sources[0].last_scanned = Some(Utc::now());
    app.replace_scan_partial(scan.clone());
    assert_eq!(app.selected(), Some(0));
    assert_eq!(app.dash_source().unwrap().id, SourceId::pacman());
    assert_eq!(app.updates_scroll(), 1);
    app.replace_scan(scan);
    assert_eq!(app.updates_scroll(), 1);
    assert_eq!(app.rows().len(), 2);
    app.focus_left();
    app.on_next();
    assert_eq!(app.dash_source().unwrap().id, SourceId::flatpak());
    app.on_prev();
    app.open_packages();
    assert_eq!(app.pkg_source(), Some(&SourceId::pacman()));
    assert!(
        app.update_plan()
            .steps
            .iter()
            .all(|s| s.source_id != SourceId::gobin())
    );
}

#[test]
fn a_report_only_source_has_no_tick_to_turn_off() {
    let mut scan = scan_with_sources(three_sources());
    scan.sources[0].id = SourceId::fwupd();
    scan.sources[0].kind = SourceKind::Fwupd;
    scan.packages.push(pkg("firmware", SourceId::fwupd()));
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    assert_eq!(app.rows()[0].id, "fwupd");
    assert_eq!(app.rows()[0].enabled, None);
    app.toggle_selected();
    assert_eq!(app.flash(), Some("fwupd: report-only"));
    assert!(app.is_enabled(&SourceId::fwupd()), "nothing was toggled");
}

#[test]
fn empty_available_sources_have_neither_a_row_nor_a_command() {
    let mut scan = scan_with_sources(three_sources());
    scan.packages.clear();
    scan.updates.clear();
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.on_next();
    app.on_prev();
    assert!(app.rows().is_empty() && app.dash_source().is_none());
    assert!(app.update_plan().is_empty());
    assert_eq!(app.scan().sources.len(), 3);
}

#[test]
fn new_selects_first_row_when_non_empty() {
    assert_eq!(app().selected(), Some(0));
    assert_eq!(app().screen(), Screen::Dashboard);
}

#[test]
fn rows_derive_counts_and_availability_per_source() {
    let rows = app().rows();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].id, "pacman");
    assert_eq!(rows[0].installed, Some(2));
    assert_eq!(rows[0].updates, Some(1));
    assert!(rows[2].id == "aur" && !rows[2].available);
}

#[test]
fn dashboard_navigation_clamps() {
    let mut app = app();
    app.on_next();
    assert_eq!(app.selected(), Some(1));
    app.on_next();
    app.on_next();
    assert_eq!(app.selected(), Some(2)); // clamped at last
    app.on_prev();
    assert_eq!(app.selected(), Some(1));
}

// --- dashboard update toggles ---
#[test]
fn source_rows_carry_the_toggle_state() {
    // Every source with an update path toggles, clean or not — its tool
    // checks for itself. aur is unavailable → nothing to toggle (None).
    let rows = app().rows();
    assert_eq!(rows[0].enabled, Some(true));
    assert_eq!(rows[1].enabled, Some(true));
    assert_eq!(rows[2].enabled, None);
}

#[test]
fn toggles_default_on_and_plan_includes_pacman() {
    let app = app();
    assert!(app.is_enabled(&SourceId::pacman()));
    let plan = app.update_plan();
    // The same full upgrade the CLI runs: clean sources are included.
    assert_eq!(plan.source_count(), 2);
    assert_eq!(plan.steps[0].source_id, SourceId::pacman());
}

#[test]
fn toggling_the_selected_source_removes_it_from_the_plan() {
    let mut app = app();
    // Dashboard cursor row 0 = pacman (the source with updates).
    app.toggle_selected();
    assert!(!app.is_enabled(&SourceId::pacman()));
    let plan = app.update_plan();
    assert!(plan.steps.iter().all(|s| s.source_id != SourceId::pacman()));
    app.toggle_selected();
    assert!(app.is_enabled(&SourceId::pacman()));
    assert_eq!(app.update_plan().source_count(), 2);
}

#[test]
fn toggling_an_unavailable_source_flashes_instead() {
    let mut app = app();
    app.on_next();
    app.on_next(); // row 2 = aur, unavailable
    app.toggle_selected();
    assert!(app.is_enabled(&SourceId::aur()), "toggle must not flip");
    let flash = app.flash().expect("explanatory flash");
    assert!(flash.contains("aur has no update path"), "{flash}");
}

#[test]
fn updates_for_filters_by_source() {
    let app = app();
    assert_eq!(app.updates_for(&SourceId::pacman()).len(), 1);
    assert_eq!(app.updates_for(&SourceId::flatpak()).len(), 0);
}

#[test]
fn the_spinner_follows_the_clock_not_the_redraw_rate() {
    // Redraws run at 30ms while scanning; the spinner must not turn into
    // a blur because of it, so its frame comes from elapsed time.
    let mut app = app();
    app.tick();
    let first = app.spinner();
    app.tick();
    assert_eq!(
        app.spinner(),
        first,
        "two redraws, same instant, same frame"
    );

    let frames = app.theme.glyphs.spinner.len();
    app.set_started(std::time::Instant::now() - std::time::Duration::from_millis(120));
    app.tick();
    assert_ne!(
        app.spinner(),
        first,
        "a frame's worth of time did advance it"
    );
    app.set_started(
        std::time::Instant::now() - std::time::Duration::from_millis(120 * frames as u64),
    );
    app.tick();
    assert_eq!(app.spinner(), first, "did not wrap around");
}

#[test]
fn scanning_flag_sets_and_is_cleared_by_a_fresh_scan() {
    let mut app = app();
    assert!(!app.is_scanning());
    app.set_scanning(true);
    assert!(app.is_scanning());
    app.replace_scan(scan_with_sources(three_sources()));
    assert!(!app.is_scanning());
}

#[test]
fn a_released_lock_takes_its_own_flash_with_it_and_no_other() {
    use crate::analyzer::dblock::DbLock;
    let mut app = app();
    let held = DbLock::Held {
        pid: 4242,
        name: "pacman".into(),
        confidence: crate::model::Confidence::Inferred,
    };
    app.set_db_lock(held.clone());
    app.set_flash(held.explain(app.privilege_tool()).unwrap_or_default());
    app.set_db_lock(DbLock::Free);
    assert_eq!(app.flash(), None, "\"wait for it\" outlived the lock");

    app.set_db_lock(held);
    app.set_flash("scan failed: boom");
    app.set_db_lock(DbLock::Free);
    assert_eq!(app.flash(), Some("scan failed: boom"));
}

#[test]
fn flash_sets_and_clears() {
    let mut app = app();
    assert!(app.flash().is_none());
    app.set_flash("hello");
    assert_eq!(app.flash(), Some("hello"));
    app.clear_flash();
    assert!(app.flash().is_none());
}

// --- post-update handoff ---
fn sample_report() -> ExecutionReport {
    use crate::executor::{StepReport, StepStatus};
    ExecutionReport {
        steps: vec![StepReport {
            label: "flatpak".to_string(),
            source_id: SourceId::flatpak(),
            targets: 1,
            status: StepStatus::Succeeded,
        }],
        log_path: std::path::PathBuf::from("/tmp/x.log"),
    }
}

#[test]
fn input_mode_tracks_the_screen() {
    let mut app = app();
    assert_eq!(app.input_mode(), InputMode::Dashboard);
    app.open_packages();
    assert_eq!(app.input_mode(), InputMode::Packages);
    app.back_packages(); // closes the pane
    app.back_packages();
    assert_eq!(app.input_mode(), InputMode::Dashboard);
}

#[test]
fn a_hidden_console_hands_the_keys_back_and_says_it_is_running() {
    let mut app = app();
    app.start_exec(24, 80, ExecKind::Update);
    assert_eq!(app.input_mode(), InputMode::Exec);
    app.hide_exec();
    assert!(app.exec_hidden());
    assert_eq!(app.input_mode(), InputMode::Dashboard);
    app.show_exec();
    assert_eq!(app.input_mode(), InputMode::Exec);
}

#[test]
fn finish_update_lands_on_the_dashboard_and_keeps_the_outcome() {
    let mut app = app();
    app.finish_update(&sample_report(), &Default::default());
    assert_eq!(app.screen(), Screen::Dashboard);
    assert_eq!(app.last_run(), Some(("1 ok".to_string(), false)));
    // Unlike a flash, a key press does not clear it.
    app.clear_flash();
    assert!(app.last_run().is_some());
}

#[test]
fn review_waits_for_the_final_scan_and_respects_navigation() {
    for moved in [false, true] {
        let mut a = app();
        a.finish_update(&sample_report(), &Default::default());
        a.set_scanning(true);
        a.review_after_scan();
        assert_eq!(a.screen(), Screen::Dashboard);
        if moved {
            a.note_activity();
            a.open_packages();
        }
        a.replace_scan(cleanup_scan());
        a.review_after_scan();
        assert_eq!(a.review_later, moved);
        assert_eq!(
            a.screen(),
            if moved {
                Screen::Packages
            } else {
                Screen::Cleanup
            }
        );
    }
}

#[test]
fn post_hook_failure_keeps_review_and_error() {
    let mut a = app();
    let mut report = sample_report();
    report.steps.push(crate::executor::StepReport {
        label: "post action".into(),
        source_id: SourceId("post-hook".into()),
        targets: 0,
        status: crate::executor::StepStatus::Failed {
            detail: "exit 1".into(),
        },
    });
    a.finish_update(&report, &Default::default());
    a.replace_scan(cleanup_scan());
    a.review_after_scan();
    assert_eq!(a.screen(), Screen::Cleanup);
    assert!(a.last_run().unwrap().0.contains("post action"));
}

#[test]
fn hidden_completion_preserves_a_package_filter() {
    let mut a = app();
    a.start_exec(24, 80, ExecKind::Update);
    a.hide_exec();
    a.note_activity();
    a.open_packages();
    a.start_filter();
    a.filter_push('x');
    a.exec_finish(sample_report());
    let report = a.take_exec_report().unwrap();
    a.finish_update(&report, &Default::default());
    a.replace_scan(cleanup_scan());
    a.review_after_scan();
    assert!(a.review_later);
    assert_eq!(a.input_mode(), InputMode::PackageFilter);
    assert_eq!(a.pkg_filter(), "x");
}

#[test]
fn empty_failed_or_cancelled_runs_do_not_open_cleanup() {
    let mut a = app();
    a.finish_update(&sample_report(), &Default::default());
    a.replace_scan(ScanResult::empty());
    a.review_after_scan();
    assert_eq!(a.screen(), Screen::Dashboard);
    for status in [
        crate::executor::StepStatus::Failed {
            detail: "exit 1".into(),
        },
        crate::executor::StepStatus::Skipped {
            reason: "cancelled".into(),
        },
    ] {
        let mut report = sample_report();
        report.steps[0].status = status;
        a.finish_update(&report, &Default::default());
        a.replace_scan(cleanup_scan());
        a.review_after_scan();
        assert_eq!(a.screen(), Screen::Dashboard);
    }
}

#[test]
fn disabled_review_and_a_new_run_cancel_automatic_navigation() {
    for disabled in [false, true] {
        let mut a = app();
        a.opts.after_update = !disabled;
        a.finish_update(&sample_report(), &Default::default());
        if !disabled {
            a.start_exec(24, 80, ExecKind::Update);
        }
        a.replace_scan(cleanup_scan());
        a.review_after_scan();
        assert_eq!(a.screen(), Screen::Dashboard);
        assert!(!a.review_later);
    }
}

#[test]
fn finish_update_calls_out_failures() {
    use crate::executor::{StepReport, StepStatus};
    let mut app = app();
    let report = ExecutionReport {
        steps: vec![
            StepReport {
                label: "pacman".to_string(),
                source_id: SourceId::pacman(),
                targets: 3,
                status: StepStatus::Failed {
                    detail: "exit 1".to_string(),
                },
            },
            StepReport {
                label: "flatpak".to_string(),
                source_id: SourceId::flatpak(),
                targets: 1,
                status: StepStatus::Succeeded,
            },
        ],
        log_path: std::path::PathBuf::from("/tmp/x.log"),
    };
    app.finish_update(&report, &Default::default());
    let (outcome, failed) = app.last_run().expect("outcome kept");
    assert!(failed);
    assert!(outcome.contains("pacman failed"), "{outcome}");
    assert!(outcome.contains("L for the log"), "{outcome}");
}

#[test]
fn finish_update_marks_an_ignored_failure_and_stays_calm() {
    use crate::executor::{StepReport, StepStatus};
    let mut app = app();
    let report = ExecutionReport {
        steps: vec![StepReport {
            label: "flatpak".to_string(),
            source_id: SourceId::flatpak(),
            targets: 0,
            status: StepStatus::Failed {
                detail: "exit 1".to_string(),
            },
        }],
        log_path: std::path::PathBuf::from("/tmp/x.log"),
    };
    let update = crate::config::schema::Update {
        ignore_failures: vec!["flatpak".to_string()],
        ..Default::default()
    };
    app.finish_update(&report, &update);
    let (outcome, failed) = app.last_run().expect("outcome kept");
    assert!(!failed, "an ignored failure must not turn the outcome red");
    assert!(outcome.contains("flatpak (ignored) failed"), "{outcome}");
}

#[test]
fn finish_update_marks_a_no_tool_skip_red_even_when_nothing_ran() {
    let mut app = app();
    let mut report = sample_report();
    report.steps[0].label = "pacman".to_string();
    report.steps[0].status = crate::executor::StepStatus::Skipped {
        reason: crate::executor::NO_PRIVILEGE_TOOL.to_string(),
    };
    app.finish_update(&report, &Default::default());
    let (text, red) = app.last_run().expect("outcome kept");
    assert!(red);
    assert!(text.contains("pacman could not run"), "{text}");
    report.steps.push(crate::executor::StepReport {
        source_id: SourceId::flatpak(),
        label: "flatpak".to_string(),
        targets: 0,
        status: crate::executor::StepStatus::Succeeded,
    });
    app.finish_update(&report, &Default::default());
    assert!(app.last_run().expect("outcome kept").1);
}

fn failed_on(ids: &[SourceId]) -> ExecutionReport {
    use crate::executor::{StepReport, StepStatus};
    let step = |id: &SourceId, failed: bool| StepReport {
        label: id.0.clone(),
        source_id: id.clone(),
        targets: 0,
        status: match failed {
            true => StepStatus::Failed {
                detail: "exit 1".to_string(),
            },
            false => StepStatus::Succeeded,
        },
    };
    ExecutionReport {
        steps: [SourceId::pacman(), SourceId::flatpak()]
            .iter()
            .map(|id| step(id, ids.contains(id)))
            .collect(),
        log_path: std::path::PathBuf::from("/tmp/x.log"),
    }
}

#[test]
fn a_failed_source_narrows_the_plan_to_itself() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    assert!(app.is_enabled(&SourceId::flatpak()));
    assert!(!app.is_enabled(&SourceId::pacman()), "pacman ran fine");
    let (outcome, _) = app.last_run().expect("outcome kept");
    assert!(outcome.contains("u retries flatpak"), "{outcome}");
    let plan = app.update_plan();
    assert!(
        plan.steps
            .iter()
            .all(|s| s.source_id == SourceId::flatpak())
    );
    assert!(!plan.is_empty());
}

#[test]
fn full_auto_shows_the_restart_step_in_its_plan() {
    let mut app = app();
    let after_pacman = |app: &App| {
        let steps = app.update_plan().steps;
        let last = steps.iter().rposition(|s| s.pacman_db).unwrap();
        steps.get(last + 1).map(|s| s.label.clone())
    };
    assert_ne!(after_pacman(&app).as_deref(), Some("restart services"));
    app.answer_auto_warning(true);
    assert_eq!(after_pacman(&app).as_deref(), Some("restart services"));
    app.opts.update.restart_services = "never".into();
    assert_ne!(after_pacman(&app).as_deref(), Some("restart services"));
}

#[test]
fn a_source_held_back_behind_pacman_is_retried_with_it() {
    use crate::executor::{StepReport, StepStatus};
    let mut app = app();
    let row = |id: SourceId, status| StepReport {
        label: id.to_string(),
        source_id: id,
        targets: 0,
        status,
    };
    let report = ExecutionReport {
        steps: vec![
            row(
                SourceId::pacman(),
                StepStatus::Failed {
                    detail: "exit 1".into(),
                },
            ),
            row(SourceId::flatpak(), StepStatus::Succeeded),
            row(
                SourceId::aur(),
                StepStatus::Skipped {
                    reason: crate::executor::DB_NOT_FINISHED.to_string(),
                },
            ),
        ],
        log_path: std::path::PathBuf::from("/tmp/x.log"),
    };
    app.finish_update(&report, &Default::default());
    assert!(app.is_enabled(&SourceId::pacman()));
    assert!(
        app.is_enabled(&SourceId::aur()),
        "aur dropped from the retry"
    );
    assert!(!app.is_enabled(&SourceId::flatpak()), "flatpak ran fine");

    // No privilege tool: pacman skipped, not failed — still retried, so
    // the retry is never aur alone.
    let mut report = report;
    report.steps[0].status = StepStatus::Skipped {
        reason: "no privilege tool found (sudo/doas/pkexec)".into(),
    };
    app.finish_update(&report, &Default::default());
    assert!(
        app.is_enabled(&SourceId::pacman()),
        "aur would be retried alone"
    );
    assert!(app.is_enabled(&SourceId::aur()));

    // pacman's status was lost (the status file write failed), so it reads
    // as never reached; aur is still held. The retry must not be aur alone.
    report.steps[0].status = StepStatus::Skipped {
        reason: "cancelled".into(),
    };
    app.finish_update(&report, &Default::default());
    assert!(
        app.is_enabled(&SourceId::pacman()),
        "a lost pacman status left aur to be retried alone"
    );
    assert!(app.is_enabled(&SourceId::aur()));
    assert!(!app.is_enabled(&SourceId::flatpak()));
}

#[test]
fn the_narrowed_plan_survives_the_rescan_after_the_run() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    app.replace_scan(scan_with_sources(three_sources()));
    assert!(!app.is_enabled(&SourceId::pacman()));
    assert!(app.is_enabled(&SourceId::flatpak()));
}

#[test]
fn a_clean_run_gives_the_whole_plan_back_on_rescan() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    app.finish_update(&failed_on(&[]), &Default::default());
    let (outcome, _) = app.last_run().expect("outcome kept");
    assert!(!outcome.contains("retries"), "{outcome}");
    app.replace_scan(scan_with_sources(three_sources()));
    assert!(app.is_enabled(&SourceId::pacman()));
    assert!(app.is_enabled(&SourceId::flatpak()));
}

#[test]
fn an_ignored_failure_is_not_offered_for_retry() {
    let mut app = app();
    let update = crate::config::schema::Update {
        ignore_failures: vec!["flatpak".to_string()],
        ..Default::default()
    };
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &update);
    assert!(app.is_enabled(&SourceId::pacman()), "plan left alone");
    let (outcome, _) = app.last_run().expect("outcome kept");
    assert!(!outcome.contains("retries"), "{outcome}");
}

#[test]
fn a_cancelled_retry_keeps_the_narrowed_plan() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    let cancelled = ExecutionReport {
        steps: Vec::new(),
        log_path: std::path::PathBuf::from("/tmp/x.log"),
    };
    app.finish_update(&cancelled, &Default::default());
    assert!(
        !app.is_enabled(&SourceId::pacman()),
        "cancel turned pacman on"
    );
    assert!(app.is_enabled(&SourceId::flatpak()));
    let (outcome, _) = app.last_run().expect("outcome kept");
    assert_eq!(outcome, "cancelled — nothing ran");
}

#[test]
fn a_running_scan_drops_the_retry_offer() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    app.replace_scan_partial(scan_with_sources(three_sources()));
    let (outcome, _) = app.last_run().expect("outcome kept");
    assert!(
        !outcome.contains("retries"),
        "u waits for the scan: {outcome}"
    );
}

#[test]
fn a_hidden_run_drops_the_retry_offer() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    app.start_exec(24, 80, ExecKind::Update);
    app.hide_exec();
    let (outcome, _) = app.last_run().expect("outcome kept");
    assert!(
        !outcome.contains("retries"),
        "u shows the console now: {outcome}"
    );
}

#[test]
fn a_toggle_drops_the_retry_offer() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    app.toggle_selected(); // row 0 = pacman back on
    assert!(app.is_enabled(&SourceId::pacman()));
    let (outcome, failed) = app.last_run().expect("outcome kept");
    assert!(failed);
    assert!(
        !outcome.contains("retries"),
        "u no longer runs just flatpak: {outcome}"
    );
    assert!(outcome.ends_with(LOG_HINT), "{outcome}");
}

#[test]
fn a_source_gone_from_the_plan_drops_the_retry_offer() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    let mut sources = three_sources();
    sources.retain(|s| s.id != SourceId::flatpak());
    app.replace_scan(scan_with_sources(sources));
    let (outcome, _) = app.last_run().expect("outcome kept");
    assert!(!outcome.contains("retries"), "{outcome}");
}

#[test]
fn a_partial_scan_after_the_run_keeps_a_space_choice() {
    let mut app = app();
    app.finish_update(&failed_on(&[SourceId::flatpak()]), &Default::default());
    app.toggle_selected(); // pacman on
    app.dash_selected = Some(1);
    app.toggle_selected(); // flatpak off
    app.replace_scan_partial(scan_with_sources(three_sources()));
    assert!(app.is_enabled(&SourceId::pacman()), "lane undid space");
    assert!(!app.is_enabled(&SourceId::flatpak()), "lane undid space");
}

#[test]
fn two_failed_steps_of_one_source_retry_it_once() {
    use crate::executor::{StepReport, StepStatus};
    let mut app = app();
    let step = |label: &str| StepReport {
        label: label.to_string(),
        source_id: SourceId::flatpak(),
        targets: 0,
        status: StepStatus::Failed {
            detail: "exit 1".to_string(),
        },
    };
    let report = ExecutionReport {
        steps: vec![step("flatpak · user"), step("flatpak · system")],
        log_path: std::path::PathBuf::from("/tmp/x.log"),
    };
    app.finish_update(&report, &Default::default());
    let (outcome, _) = app.last_run().expect("outcome kept");
    assert!(outcome.contains("u retries flatpak · L"), "{outcome}");
}

// --- package list ---
#[test]
fn enter_on_a_dashboard_row_opens_that_sources_packages() {
    let mut app = app();
    app.on_next(); // select flatpak
    app.open_packages();
    assert_eq!(app.screen(), Screen::Packages);
    assert_eq!(app.input_mode(), InputMode::Packages);
    assert_eq!(app.pkg_source(), Some(&SourceId::flatpak()));
    let names: Vec<&str> = app
        .visible_packages()
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, vec!["org.x.App"]);
}

#[test]
fn pane_resize_is_bounded_in_both_directions() {
    let mut app = app();
    assert_eq!(app.pane_bias(), 0);
    app.resize_pane(2);
    assert_eq!(app.pane_bias(), 2);
    for _ in 0..60 {
        app.resize_pane(2);
    }
    assert_eq!(app.pane_bias(), 60, "clamped wide");
    for _ in 0..80 {
        app.resize_pane(-2);
    }
    assert_eq!(app.pane_bias(), -30, "clamped narrow");
}

#[test]
fn expanded_why_returns_to_the_permanent_package_pane() {
    let mut app = app();
    app.open_packages();
    assert_eq!(app.pkg_sort(), PkgSort::Size, "size is the default sort");
    app.toggle_why();
    assert_eq!(app.input_mode(), InputMode::Why);
    app.back_packages();
    assert_eq!(app.input_mode(), InputMode::Packages);
    app.back_packages();
    assert_eq!(app.screen(), Screen::Dashboard);
}

#[test]
fn pkg_source_is_flatpak_only_for_flatpak_sources() {
    let mut native = app();
    assert!(!native.pkg_source_is_flatpak()); // nothing open
    native.open_packages(); // pacman
    assert!(!native.pkg_source_is_flatpak());

    let mut flat = app();
    flat.on_next(); // flatpak
    flat.open_packages();
    assert!(flat.pkg_source_is_flatpak());
}

#[test]
fn visible_packages_sort_by_name_and_cursor_clamps() {
    let mut app = app();
    app.open_packages(); // pacman: a, b
    let names: Vec<&str> = app
        .visible_packages()
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, vec!["a", "b"]);
    app.pkg_move(1);
    assert_eq!(app.pkg_cursor(), 1);
    app.pkg_move(5);
    assert_eq!(app.pkg_cursor(), 1); // clamped
    app.pkg_move(-10);
    assert_eq!(app.pkg_cursor(), 0);
    assert_eq!(app.pkg_total(), 2);
}

// --- overlap screen ---
fn overlap_scan() -> ScanResult {
    let mut s = scan_with_sources(three_sources());
    let mut ff_native = pkg("firefox", SourceId::pacman());
    ff_native.install_reason = InstallReason::Explicit;
    let mut ff_flat = pkg("org.mozilla.firefox", SourceId::flatpak());
    ff_flat.description = Some("Firefox".to_string());
    let mut gimp_native = pkg("gimp", SourceId::pacman());
    gimp_native.install_reason = InstallReason::Explicit;
    let mut gimp_flat = pkg("org.gimp.GIMP", SourceId::flatpak());
    gimp_flat.description = Some("GIMP".to_string());
    s.packages = vec![ff_native, ff_flat, gimp_native, gimp_flat];
    s
}

#[test]
fn overlaps_recompute_per_scan_and_drive_the_screen() {
    let mut app = App::new(
        scan_with_sources(three_sources()),
        Theme::none(),
        AppOptions::test(),
    );
    assert_eq!(app.overlap_count(), 0);
    app.replace_scan(overlap_scan());
    assert_eq!(app.overlap_count(), 2);

    app.open_overlaps();
    assert_eq!(app.screen(), Screen::Overlaps);
    assert_eq!(app.input_mode(), InputMode::Overlaps);
    // Sorted by display name: Firefox, GIMP.
    assert_eq!(app.selected_overlap().unwrap().display_name, "Firefox");
    app.on_next();
    assert_eq!(app.selected_overlap().unwrap().display_name, "GIMP");
    app.on_next(); // clamped
    assert_eq!(app.overlap_cursor(), 1);
    app.on_prev();
    app.on_prev(); // clamped at 0
    assert_eq!(app.overlap_cursor(), 0);
    app.close_overlaps();
    assert_eq!(app.screen(), Screen::Dashboard);
}

#[test]
fn migrate_pane_toggles_flips_and_unwinds() {
    let mut scan = overlap_scan();
    scan.profile_dir_sizes
        .insert("~/.mozilla".to_string(), 1_000);
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.open_overlaps();
    assert!(!app.is_migrate_open());

    // Enter (ToggleWhy on this screen) opens the report.
    app.toggle_why();
    assert!(app.is_migrate_open());
    let report = app.migration_report().expect("report");
    // firefox is explicit native + unknown flatpak → primary native.
    assert_eq!(report.direction, Direction::ToNative);
    assert_eq!(report.mappings.len(), 1);

    // d flips; moving the cursor clears the override but keeps the pane.
    app.flip_migrate_direction();
    assert_eq!(
        app.migration_report().expect("report").direction,
        Direction::ToFlatpak
    );
    app.on_next();
    assert!(app.is_migrate_open());
    app.on_prev();
    assert_eq!(
        app.migration_report().expect("report").direction,
        Direction::ToNative,
        "cursor movement must clear the direction override"
    );

    // Esc unwinds the pane first, then the screen.
    app.close_overlaps();
    assert!(!app.is_migrate_open());
    assert_eq!(app.screen(), Screen::Overlaps);
    app.close_overlaps();
    assert_eq!(app.screen(), Screen::Dashboard);
}

// --- migration execution ---
fn failed_report() -> ExecutionReport {
    use crate::executor::{StepReport, StepStatus};
    ExecutionReport {
        steps: vec![StepReport {
            label: "flatpak".to_string(),
            source_id: SourceId::flatpak(),
            targets: 1,
            status: StepStatus::Failed {
                detail: "exit 1".to_string(),
            },
        }],
        log_path: std::path::PathBuf::from("/tmp/x.log"),
    }
}

fn staged() -> StagedRemoval {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.toggle_why();
    app.flip_migrate_direction();
    StagedRemoval {
        report: app.migration_report().unwrap(),
        candidate: app.selected_overlap().unwrap().clone(),
        backup: Some("/b/firefox/1".to_string()),
    }
}

#[test]
fn successful_migration_arms_removal_on_the_overlap_screen() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.toggle_why();
    app.stage_removal(Some(staged()));
    assert!(!app.is_removal_armed(), "staged is not armed yet");
    app.start_exec(10, 40, ExecKind::Migrate);
    assert_eq!(app.exec_kind(), ExecKind::Migrate);

    app.finish_migration(&sample_report());
    assert_eq!(app.screen(), Screen::Overlaps, "stays for the verify step");
    assert!(app.is_removal_armed());
    assert!(app.removal_why().is_some());
    assert!(
        app.flash().unwrap().contains("R removes the source"),
        "{:?}",
        app.flash()
    );
}

#[test]
fn failed_migration_never_arms_removal() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.stage_removal(Some(staged()));
    app.finish_migration(&failed_report());
    assert!(!app.is_removal_armed());
    assert!(app.removal_why().is_none());
    assert!(
        app.flash().unwrap().contains("source data untouched"),
        "{:?}",
        app.flash()
    );
}

#[test]
fn a_source_that_stays_says_why_and_the_next_scan_may_free_it() {
    let mut scan = overlap_scan();
    let mut needs = pkg("plugin", SourceId::pacman());
    needs.depends_on = vec!["gimp".into()];
    scan.packages.push(needs);
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.stage_removal(copied_gimp().staged_removal.take());
    app.finish_migration(&sample_report());
    assert!(
        app.flash()
            .unwrap()
            .ends_with("gimp stays: needed by plugin")
    );
    assert!(app.removal_now().is_err());
    app.replace_scan(overlap_scan());
    assert!(app.removal_now().is_ok(), "nothing needs it any more");
}

#[test]
fn cancelled_migration_never_arms_removal() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.stage_removal(Some(staged()));
    let mut report = sample_report();
    report.steps[0].status = crate::executor::StepStatus::Skipped {
        reason: "cancelled".into(),
    };
    app.finish_migration(&report);
    assert!(!app.is_removal_armed());
}

#[test]
fn esc_and_cursor_moves_disarm_and_keep_the_source() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.stage_removal(Some(staged()));
    app.finish_migration(&sample_report());
    assert!(app.is_removal_armed());
    // Esc keeps the source and names the backup.
    app.close_overlaps();
    assert!(!app.is_removal_armed());
    assert_eq!(app.screen(), Screen::Overlaps, "esc only disarms first");
    assert!(
        app.flash().unwrap().contains("backup at /b/firefox/1"),
        "{:?}",
        app.flash()
    );

    // Cursor movement disarms too — the removal was per-candidate.
    app.stage_removal(Some(staged()));
    app.finish_migration(&sample_report());
    app.on_next();
    assert!(!app.is_removal_armed());
}

#[test]
fn finish_removal_reports_and_clears_everything() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.stage_removal(Some(staged()));
    app.finish_migration(&sample_report());
    app.start_exec(10, 40, ExecKind::Removal);
    app.finish_removal(&sample_report());
    assert!(!app.is_removal_armed());
    assert!(app.removal_why().is_none());
    assert!(
        app.flash().unwrap().contains("migration complete"),
        "{:?}",
        app.flash()
    );

    // A failed removal reports honestly.
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.stage_removal(Some(staged()));
    app.finish_removal(&failed_report());
    assert!(
        app.flash().unwrap().contains("removal FAILED"),
        "{:?}",
        app.flash()
    );
}

#[test]
fn flip_does_nothing_while_the_pane_is_closed() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.flip_migrate_direction();
    assert!(app.migration_report().is_some());
    assert!(!app.is_migrate_open());
    // The default direction is untouched.
    assert_eq!(
        app.migration_report().expect("report").direction,
        Direction::ToNative
    );
}

#[test]
fn overlap_cursor_survives_a_shrinking_rescan() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.on_next(); // cursor 1
    app.replace_scan(scan_with_sources(three_sources())); // 0 overlaps
    assert_eq!(app.overlap_cursor(), 0);
    assert!(app.selected_overlap().is_none());
}

// --- cleanup screen ---
fn cleanup_scan() -> ScanResult {
    let mut s = scan_with_sources(three_sources());
    // orphan1/orphan2: dependency-installed, nothing requires them.
    let mut o1 = pkg("orphan1", SourceId::pacman());
    o1.install_reason = InstallReason::Dependency;
    o1.size_bytes = Some(1_000_000);
    let mut o2 = pkg("orphan2", SourceId::pacman());
    o2.install_reason = InstallReason::Dependency;
    // used dependency + its user.
    let mut used = pkg("useddep", SourceId::pacman());
    used.install_reason = InstallReason::Dependency;
    let mut user = pkg("consumer", SourceId::pacman());
    user.install_reason = InstallReason::Explicit;
    user.depends_on = vec!["useddep".to_string()];
    // one unused runtime with a size, one used by an app.
    let mut spare_rt = pkg("org.kde.Platform", SourceId::flatpak());
    spare_rt.runtime = true;
    spare_rt.size_bytes = Some(457_000_000);
    let mut used_rt = pkg("org.gnome.Platform", SourceId::flatpak());
    used_rt.runtime = true;
    let mut fp_app = pkg("org.x.App", SourceId::flatpak());
    fp_app.depends_on = vec!["org.gnome.Platform".to_string()];
    s.packages = vec![o1, o2, used, user, spare_rt, used_rt, fp_app];
    s
}

#[test]
fn cleanup_screen_lists_orphans_with_cursor_and_why() {
    let mut app = App::new(cleanup_scan(), Theme::none(), AppOptions::test());
    assert_eq!(app.orphan_count(), 2);
    app.open_cleanup();
    assert_eq!(app.screen(), Screen::Cleanup);
    assert_eq!(app.input_mode(), InputMode::Cleanup);
    assert_eq!(app.selected_orphan(), Some("orphan1"));
    app.on_next();
    assert_eq!(app.selected_orphan(), Some("orphan2"));
    app.on_next(); // clamped
    assert_eq!(app.cleanup_cursor(), 1);

    // Enter → why pane for the selection; verdict must be likely safe.
    app.toggle_why();
    assert!(app.is_cleanup_why_open());
    match app.cleanup_why_report().expect("report") {
        crate::analyzer::WhyReport::Found(d) => {
            assert_eq!(d.package, "orphan2");
            assert_eq!(d.verdict, crate::analyzer::Verdict::LikelySafe);
        }
        other => panic!("expected found, got {other:?}"),
    }
    // Esc unwinds the why pane first, then the screen.
    app.back_cleanup();
    assert!(!app.is_cleanup_why_open());
    assert_eq!(app.screen(), Screen::Cleanup);
    app.back_cleanup();
    assert_eq!(app.screen(), Screen::Dashboard);
}

#[test]
fn removal_needs_the_open_why_report_and_a_finished_scan() {
    let mut app = App::new(cleanup_scan(), Theme::none(), AppOptions::test());
    assert!(app.remove_plan().is_err(), "dashboard");
    app.open_cleanup();
    assert!(app.remove_plan().unwrap_err().contains("why"));
    app.toggle_why();
    let plan = app.remove_plan().unwrap();
    assert_eq!(plan.steps[0].command, ["pacman", "-Rns", "orphan1"]);
    app.set_scanning(true);
    assert!(app.remove_plan().unwrap_err().contains("finished scan"));
    app.set_scanning(false);
    app.scan.sources[0].scan_error = Some("boom".into());
    assert!(app.remove_plan().is_err(), "a failed scan can miss a user");
}

#[test]
fn the_package_list_removes_only_from_the_expanded_report() {
    let mut app = App::new(cleanup_scan(), Theme::none(), AppOptions::test());
    app.open_packages();
    let names: Vec<_> = app
        .visible_packages()
        .iter()
        .map(|p| p.name.clone())
        .collect();
    for (i, name) in names.iter().enumerate() {
        app.pkg_cursor = i;
        app.why_scroll = None;
        assert!(app.remove_plan().is_err(), "{name}: the pane is not enough");
        app.toggle_why();
        assert_eq!(app.remove_plan().is_ok(), name != "useddep", "{name}");
    }
}

#[test]
fn cache_keys_work_only_on_the_cleanup_screen_with_something_to_clean() {
    let mut scan = cleanup_scan();
    scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(7);
    scan.cache_sizes.paccache = "paccache -rk3".into();
    let mut app = App::new(scan, Theme::none(), AppOptions::test());
    app.open_storage();
    assert!(
        app.clean_pacman_plan().is_err(),
        "storage shares the key map"
    );
    app.open_cleanup();
    assert!(app.clean_pacman_plan().is_ok());
    app.scan.cache_sizes.aur_cache_bytes = Some(0);
    assert!(app.clean_aur_plan().is_err());
    app.scan.cache_sizes.pacman_cache_reclaimable_bytes = Some(0);
    assert!(app.clean_pacman_plan().is_err());
}

#[test]
fn a_no_to_the_tool_is_not_called_a_failure() {
    let mut app = app();
    app.exec_kind = ExecKind::Remove;
    let mut report = sample_report();
    app.finish_one(&report);
    assert_eq!(app.flash(), Some("removal done"));
    report.steps[0].status = crate::executor::StepStatus::Failed {
        detail: "exit 1".into(),
    };
    app.finish_one(&report);
    let flash = app.flash().unwrap().to_string();
    assert!(flash.starts_with("removal did"), "{flash}");
    // Cancelled at the password: nothing was removed.
    report.steps[0].status = crate::executor::StepStatus::Skipped {
        reason: "cancelled".into(),
    };
    app.finish_one(&report);
    assert_eq!(app.flash(), Some("removal did not run"));
    // Stopped between two commands: the first one did its part.
    let mut done = report.steps[0].clone();
    done.status = crate::executor::StepStatus::Succeeded;
    report.steps.insert(0, done);
    app.finish_one(&report);
    assert_eq!(app.flash(), Some("removal did not finish"));
}

#[test]
fn orphan_ignore_filters_the_cleanup_list() {
    let opts = AppOptions {
        orphan_ignore: vec!["orphan1".to_string()],
        ..AppOptions::test()
    };
    let app = App::new(cleanup_scan(), Theme::none(), opts);
    assert_eq!(app.cleanup_orphans(), ["orphan2"]);
    assert_eq!(app.orphan_count(), 1, "dashboard count matches");
}

#[test]
fn overlap_confidence_floor_filters_the_screen() {
    // suffix match = Inferred; a Confirmed-only floor hides it.
    let mut s = scan_with_sources(three_sources());
    let mut native = pkg("celluloid", SourceId::pacman());
    native.install_reason = InstallReason::Explicit;
    let fp = pkg("io.github.x.celluloid", SourceId::flatpak());
    s.packages = vec![native, fp];
    let all = App::new(s.clone(), Theme::none(), AppOptions::test());
    assert_eq!(all.overlap_count(), 1);
    let strict = App::new(
        s,
        Theme::none(),
        AppOptions {
            min_confidence: crate::config::MinConfidence::Confirmed,
            ..AppOptions::test()
        },
    );
    assert_eq!(
        strict.overlap_count(),
        0,
        "inferred match must not clear a confirmed floor"
    );
}

#[test]
fn unused_runtime_summary_counts_and_sizes() {
    let app = App::new(cleanup_scan(), Theme::none(), AppOptions::test());
    // org.kde.Platform unused (457 MB); org.gnome.Platform used by org.x.App.
    assert_eq!(app.unused_runtime_summary(), (1, 457_000_000));
    assert_eq!(app.orphan_size("orphan1"), Some(1_000_000));
    assert_eq!(app.orphan_size("orphan2"), None);
}

// --- package-list sort modes ---
fn sorted_app() -> App {
    // pacman: a (update pending), b explicit, c dependency w/ sizes.
    let mut s = scan_with_sources(three_sources());
    let mut b = pkg("b", SourceId::pacman());
    b.install_reason = InstallReason::Explicit;
    b.size_bytes = Some(10);
    let mut c = pkg("c", SourceId::pacman());
    c.install_reason = InstallReason::Dependency;
    c.size_bytes = Some(99);
    let mut a = pkg("a", SourceId::pacman());
    a.install_reason = InstallReason::Explicit;
    s.packages = vec![a, b, c];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    app
}

fn row_names(app: &App) -> Vec<String> {
    app.pkg_rows()
        .iter()
        .map(|r| match r {
            PkgRow::Header(label, n) => format!("[{label} {n}]"),
            PkgRow::Pkg(p) => p.name.clone(),
        })
        .collect()
}

#[test]
fn updates_first_puts_pending_on_top_with_headers() {
    let mut app = sorted_app();
    app.cycle_sort(); // size → updates
    assert_eq!(app.pkg_sort(), PkgSort::UpdatesFirst);
    assert_eq!(
        row_names(&app),
        vec!["[pending updates 1]", "a", "[up to date 2]", "b", "c"]
    );
    // Cursor domain is packages only; row index skips the headers.
    let names: Vec<&str> = app
        .visible_packages()
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, vec!["a", "b", "c"]);
    assert_eq!(app.pkg_row_index(&app.pkg_rows()), 1); // cursor 0 = "a", under a header
    assert!(app.pkg_update("a").is_some());
    assert!(!app.pkg_update("b").is_some());
}

#[test]
fn updates_first_drops_headers_when_nothing_is_pending() {
    let mut s = scan_with_sources(three_sources());
    s.packages = vec![pkg("a", SourceId::pacman()), pkg("b", SourceId::pacman())];
    s.updates.clear();
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    assert_eq!(row_names(&app), vec!["a", "b"], "headers must vanish");
}

#[test]
fn reason_sort_groups_by_install_reason() {
    let mut app = sorted_app();
    app.cycle_sort(); // size → updates
    app.cycle_sort(); // updates → reason
    assert_eq!(app.pkg_sort(), PkgSort::Reason);
    assert_eq!(
        row_names(&app),
        vec!["[explicit 2]", "a", "b", "[dependencies 1]", "c"]
    );
}

#[test]
fn reason_sort_labels_flatpak_apps_and_runtimes() {
    let mut s = scan_with_sources(three_sources());
    let mut rt = pkg("org.gnome.Platform", SourceId::flatpak());
    rt.runtime = true;
    s.packages = vec![pkg("org.x.App", SourceId::flatpak()), rt];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.on_next(); // flatpak
    app.open_packages();
    app.cycle_sort(); // size → updates
    app.cycle_sort(); // updates → reason
    assert_eq!(
        row_names(&app),
        vec![
            "[apps 1]",
            "org.x.App",
            "[runtimes 1]",
            "org.gnome.Platform"
        ]
    );
}

#[test]
fn size_sort_is_largest_first_and_name_sort_is_plain() {
    let mut app = sorted_app();
    // Size is the default, and a pending update stays on top of it:
    // a is pending, then c (99) > b (10).
    assert_eq!(app.pkg_sort(), PkgSort::Size);
    assert_eq!(
        row_names(&app),
        vec!["[pending updates 1]", "a", "[up to date 2]", "c", "b"]
    );
    app.cycle_sort(); // updates
    app.cycle_sort(); // reason
    app.cycle_sort(); // name
    assert_eq!(app.pkg_sort(), PkgSort::Name);
    assert_eq!(row_names(&app), vec!["a", "b", "c"]);
    app.cycle_sort(); // wraps back to size
    assert_eq!(app.pkg_sort(), PkgSort::Size);
}

#[test]
fn size_sort_drops_the_headers_when_nothing_is_pending() {
    let mut s = scan_with_sources(three_sources());
    let mut big = pkg("big", SourceId::pacman());
    big.size_bytes = Some(99);
    let mut small = pkg("small", SourceId::pacman());
    small.size_bytes = Some(1);
    s.packages = vec![small, big];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    assert_eq!(
        row_names(&app),
        vec!["big", "small"],
        "headers would be noise"
    );
}

#[test]
fn cycle_sort_snaps_the_cursor_home() {
    let mut app = sorted_app();
    app.pkg_move(2);
    assert_eq!(app.pkg_cursor(), 2);
    app.cycle_sort();
    assert_eq!(app.pkg_cursor(), 0);
    assert_eq!(app.pkg_offset(), 0);
}

#[test]
fn filter_overrides_the_sort_without_headers() {
    let mut app = sorted_app();
    app.start_filter();
    app.filter_push('b');
    assert_eq!(row_names(&app), vec!["b"], "no headers while filtering");
}

#[test]
fn scrolloff_counts_header_rows() {
    // 50 packages, one pending → 52 rows under the updates sort. The
    // offset math must run in row space or the cursor drifts by the
    // header count.
    let mut s = scan_with_sources(three_sources());
    s.packages = (0..50)
        .map(|i| pkg(&format!("p{i:02}"), SourceId::pacman()))
        .collect();
    s.updates = vec![upd("p00", SourceId::pacman())];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    app.cycle_sort(); // size → updates: the sort that groups
    app.set_pkg_viewport(10);
    assert_eq!(app.pkg_rows().len(), 52);
    app.pkg_move(20); // cursor pkg 20 → row 22
    assert_eq!(app.pkg_row_index(&app.pkg_rows()), 22);
    // Row 22 must sit 4 rows above the bottom: offset 22-(10-1-4) = 17.
    assert_eq!(app.pkg_offset(), 17);
}

// --- scrolloff ---
#[test]
fn scrolloff_is_inert_when_everything_fits() {
    assert_eq!(scrolloff(0, 3, 5, 10), 0);
    assert_eq!(scrolloff(7, 3, 5, 10), 0, "stale offset resets");
    assert_eq!(scrolloff(0, 3, 5, 0), 0, "zero viewport");
}

#[test]
fn scrolloff_keeps_a_margin_from_the_bottom_going_down() {
    // 100 rows, 20 visible. Walking down from the top: no scroll until
    // the cursor would come within 4 rows of the bottom edge.
    let mut offset = 0;
    for cursor in 0..=15 {
        offset = scrolloff(offset, cursor, 100, 20);
        assert_eq!(offset, 0, "cursor {cursor} scrolled too early");
    }
    offset = scrolloff(offset, 16, 100, 20);
    assert_eq!(offset, 1, "margin row reached — start scrolling");
    offset = scrolloff(offset, 40, 100, 20);
    assert_eq!(offset, 25, "cursor sits 4 rows above the bottom");
}

#[test]
fn scrolloff_reversing_walks_up_before_scrolling() {
    // Deep in the list, cursor 4 from the bottom (offset 25, cursor 40).
    // Moving up: the view holds still until the cursor is 4 from the top.
    let mut offset = 25;
    for cursor in (30..40).rev() {
        offset = scrolloff(offset, cursor, 100, 20);
        assert_eq!(offset, 25, "cursor {cursor} scrolled too early");
    }
    offset = scrolloff(offset, 28, 100, 20); // 4 from the top → scroll
    assert_eq!(offset, 24);
    offset = scrolloff(offset, 10, 100, 20);
    assert_eq!(offset, 6, "cursor stays 4 rows below the top");
}

#[test]
fn scrolloff_clamps_at_the_list_edges() {
    assert_eq!(scrolloff(0, 99, 100, 20), 80, "end of list");
    assert_eq!(scrolloff(80, 0, 100, 20), 0, "back to the top");
    // Tiny viewport: margin shrinks instead of the bounds crossing.
    assert_eq!(scrolloff(0, 50, 100, 3), 49);
}

#[test]
fn pkg_move_applies_scrolloff_through_the_viewport() {
    let mut s = scan_with_sources(three_sources());
    s.packages = (0..50)
        .map(|i| pkg(&format!("p{i:02}"), SourceId::pacman()))
        .collect();
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    app.set_pkg_viewport(10);
    assert_eq!(app.pkg_offset(), 0);
    app.pkg_move(20);
    // Cursor 20, viewport 10 → cursor 4 rows above the bottom edge.
    assert_eq!(app.pkg_offset(), 15);
    app.pkg_move(-1);
    assert_eq!(app.pkg_offset(), 15, "walks up inside the view first");
    app.pkg_move(-11);
    // Cursor 8 → must sit 4 below the top → offset 4.
    assert_eq!(app.pkg_offset(), 4);
    app.filter_push('p');
    assert_eq!(app.pkg_offset(), 0, "filter snaps the window home");
}

#[test]
fn a_filter_matches_name_then_version_source_description() {
    let mut p = pkg("ripgrep", SourceId::pacman());
    p.version = "14.1.1-1".to_string();
    p.description = Some("A search tool that respects gitignore".to_string());

    // Name is fuzzy, and outranks every other field.
    assert_eq!(pkg_match("rg", &p).map(|(f, _)| f), Some(MatchField::Name));
    assert_eq!(
        pkg_match("ripgrep", &p).map(|(f, _)| f),
        Some(MatchField::Name)
    );
    // The rest want the query to actually appear.
    assert_eq!(
        pkg_match("14.1", &p).map(|(f, _)| f),
        Some(MatchField::Version)
    );
    assert_eq!(
        pkg_match("pacman", &p).map(|(f, _)| f),
        Some(MatchField::Source)
    );
    assert_eq!(
        pkg_match("gitignore", &p).map(|(f, _)| f),
        Some(MatchField::Description)
    );
    assert_eq!(pkg_match("zzz", &p), None);
}

#[test]
fn short_queries_do_not_match_the_shared_fields() {
    let mut p = pkg("zzz", SourceId::pacman());
    p.version = "1".to_string();
    p.description = Some("an ordinary description".to_string());
    // "a" is in "pacman", in the description, and one char of the version:
    // matching on any of those would return the entire list.
    assert_eq!(pkg_match("a", &p), None);
    assert_eq!(pkg_match("pa", &p), None, "two chars is still the source");
    assert_eq!(
        pkg_match("pac", &p).map(|(f, _)| f),
        Some(MatchField::Source)
    );
}

#[test]
fn a_name_hit_sorts_above_a_description_hit() {
    let mut s = scan_with_sources(three_sources());
    let mut by_desc = pkg("aardvark", SourceId::pacman());
    by_desc.description = Some("the best editor around".to_string());
    let by_name = pkg("editor", SourceId::pacman());
    s.packages = vec![by_desc, by_name];
    let mut app = App::new(s, Theme::none(), AppOptions::test());
    app.open_packages();
    app.start_filter();
    for c in "editor".chars() {
        app.filter_push(c);
    }
    let names: Vec<&str> = app
        .visible_packages()
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, vec!["editor", "aardvark"]);
    assert_eq!(
        app.filter_fields(),
        vec![(MatchField::Name, 1), (MatchField::Description, 1)]
    );
}

#[test]
fn fuzzy_filter_narrows_and_snaps_the_cursor() {
    let mut app = app();
    app.open_packages();
    app.pkg_move(1); // cursor on "b"
    app.start_filter();
    assert_eq!(app.input_mode(), InputMode::PackageFilter);
    app.filter_push('a');
    assert_eq!(app.pkg_cursor(), 0); // snapped to best hit
    let names: Vec<&str> = app
        .visible_packages()
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, vec!["a"]);
    app.filter_accept();
    assert_eq!(app.input_mode(), InputMode::Packages);
    assert_eq!(app.pkg_filter(), "a");
}

#[test]
fn filter_cancel_drops_the_query_but_accept_keeps_it() {
    let mut app = app();
    app.open_packages();
    app.start_filter();
    app.filter_push('a');
    app.filter_cancel();
    assert_eq!(app.pkg_filter(), "");
    assert_eq!(app.visible_packages().len(), 2);
}

#[test]
fn esc_unwinds_the_filter_then_the_screen() {
    let mut app = app();
    app.open_packages();
    app.start_filter();
    app.filter_push('a');
    app.filter_accept();
    assert_eq!(app.pkg_filter(), "a");

    app.back_packages(); // 1: clears the filter
    assert_eq!(app.pkg_filter(), "");
    assert_eq!(app.screen(), Screen::Packages);

    app.back_packages(); // 2: back to the dashboard
    assert_eq!(app.screen(), Screen::Dashboard);
}

#[test]
fn why_report_follows_the_cursor() {
    let mut app = app();
    app.open_packages();
    let report = app.why_report().expect("selected row has a report");
    match report {
        crate::analyzer::WhyReport::Found(p) => assert_eq!(p.package, "a"),
        other => panic!("expected pacman report, got {other:?}"),
    }
}

/// Two transactions touching one package, in the shape pacman writes.
const LOG: &str = "\
[2026-05-29T10:00:00+0530] [ALPM] transaction started
[2026-05-29T10:00:01+0530] [ALPM] installed a (1.0-1)
[2026-05-29T10:00:02+0530] [ALPM] transaction completed
[2026-09-03T09:00:00+0530] [ALPM] transaction started
[2026-09-03T09:00:01+0530] [ALPM] upgraded a (1.0-1 -> 2.0-1)
[2026-09-03T09:00:02+0530] [ALPM] transaction completed
";

#[test]
fn package_history_summarises_the_seeded_log() {
    let mut app = app();
    app.set_history(LOG);
    assert_eq!(
        app.package_history("a").as_deref(),
        Some("installed 2026-05-29, upgraded once, last 2026-09-03")
    );
}

#[test]
fn package_history_says_nothing_about_a_package_the_log_misses() {
    let mut app = app();
    app.set_history(LOG);
    // Not the same claim as "never installed" — the pane omits the line.
    assert_eq!(app.package_history("b"), None);
}

#[test]
fn package_history_is_empty_without_a_log() {
    // Nothing seeded: no filesystem read, no history, no panic.
    assert_eq!(app().package_history("a"), None);
}

/// Two transactions: a mixed one, and an interrupted one below it.
const SCREEN_LOG: &str = "\
[2026-09-01T18:30:00+0530] [ALPM] transaction started
[2026-09-01T18:30:01+0530] [ALPM] upgraded a (1.0-1 -> 2.0-1)
[2026-09-01T18:30:02+0530] [ALPM] upgraded b (1.0-1 -> 2.0-1)
[2026-09-03T22:01:00+0530] [ALPM] transaction started
[2026-09-03T22:01:01+0530] [ALPM] removed c (1.0-1)
[2026-09-03T22:01:02+0530] [ALPM] installed d (1.0-1)
[2026-09-03T22:01:03+0530] [ALPM] transaction completed
";

fn history_app() -> App {
    let mut app = app();
    app.set_history(SCREEN_LOG);
    app.open_history();
    app
}

#[test]
fn history_opens_on_the_newest_transaction_with_the_list_focused() {
    let app = history_app();
    assert_eq!(app.screen(), Screen::History);
    assert_eq!(app.input_mode(), InputMode::History);
    assert_eq!(app.history_focus(), HistoryPane::Transactions);
    let run = app.selected_run().expect("a selection");
    assert_eq!(
        crate::analyzer::history::run_started(run)
            .expect("start")
            .format("%Y-%m-%d %H:%M")
            .to_string(),
        "2026-09-03 22:01",
        "newest first"
    );
}

#[test]
fn moving_the_transaction_cursor_changes_the_detail_and_resets_its_scroll() {
    let mut app = history_app();
    app.focus_right();
    app.on_next(); // scroll the package pane
    assert_eq!(app.history_scroll(), 1);
    app.focus_left();
    app.on_next(); // next transaction
    assert_eq!(app.history_cursor(), 1);
    assert_eq!(
        app.history_scroll(),
        0,
        "a new transaction opens at its first row"
    );
    let run = app.selected_run().expect("a selection");
    assert_eq!(crate::analyzer::history::run_summary(run), "2 upgraded");
    assert!(
        run.iter().any(|tx| tx.completed.is_none()),
        "the interrupted run is kept"
    );
}

#[test]
fn the_focused_pane_owns_the_cursor() {
    let mut app = history_app();
    app.focus_right();
    assert_eq!(app.history_focus(), HistoryPane::Packages);
    app.on_next();
    assert_eq!(app.history_cursor(), 0, "the list must not move");
    assert_eq!(app.history_scroll(), 1);
    app.on_prev();
    assert_eq!(app.history_scroll(), 0);
}

#[test]
fn the_package_pane_scroll_stops_at_the_last_row() {
    let mut app = history_app();
    app.focus_right();
    // Selection is the removed+installed transaction: two groups, two
    // events, four rows.
    for _ in 0..50 {
        app.on_next();
    }
    assert_eq!(app.history_scroll(), 3);
}

#[test]
fn a_helper_run_is_one_row_not_one_per_built_package() {
    // What paru actually writes: a transaction per package it builds.
    let mut app = app();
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
    assert_eq!(app.history_transactions().len(), 3);
    assert_eq!(app.history_runs().len(), 1, "the user upgraded once");
    let run = app.selected_run().expect("a selection");
    assert_eq!(crate::analyzer::history::run_summary(run), "3 upgraded");
}

#[test]
fn esc_unwinds_the_pane_focus_before_the_screen() {
    let mut app = history_app();
    app.focus_right();
    app.back_history();
    assert_eq!(app.history_focus(), HistoryPane::Transactions);
    assert_eq!(app.screen(), Screen::History);
    app.back_history();
    assert_eq!(app.screen(), Screen::Dashboard);
}

#[test]
fn a_log_with_nothing_in_it_navigates_without_panicking() {
    let mut app = app();
    app.open_history(); // nothing seeded — no log, no rows
    assert!(app.selected_run().is_none());
    app.on_next();
    app.focus_right();
    app.on_next();
    assert_eq!(app.history_cursor(), 0);
    assert_eq!(app.history_scroll(), 0);
}

#[test]
fn exec_and_log_overlays_outrank_the_screen() {
    // Both overlays fire from the dashboard now.
    let mut app = app();
    app.open_log("a\nb\nc".to_string());
    assert_eq!(app.input_mode(), InputMode::LogView);
    app.log_scroll(-5);
    assert_eq!(app.log_view().unwrap().scroll, 2); // clamped to last line
    app.log_scroll(10);
    assert_eq!(app.log_view().unwrap().scroll, 0);
    app.close_log();
    assert_eq!(app.input_mode(), InputMode::Dashboard);

    app.start_exec(10, 40, ExecKind::Update);
    assert_eq!(app.input_mode(), InputMode::Exec);
    assert!(!app.exec_is_done());
    app.exec_feed(b"out\r\n");
    let screen = app.exec().expect("console open").parser.screen();
    assert!(
        screen.contents().contains("out"),
        "vt100 did not take the feed"
    );
    app.exec_finish(sample_report());
    assert!(app.exec_is_done());
    let report = app.take_exec_report().expect("report");
    assert_eq!(report.succeeded(), 1);
    assert!(app.exec().is_none());
    assert_eq!(app.input_mode(), InputMode::Dashboard);
}

#[test]
fn replace_scan_keeps_a_toggle() {
    let mut app = app();
    app.toggle_selected(); // pacman off
    assert!(!app.is_enabled(&SourceId::pacman()));
    app.replace_scan(scan_with_sources(vec![Source {
        id: SourceId::pacman(),
        kind: SourceKind::Pacman,
        available: true,
        last_scanned: None,
        accurate_updates: true,
        scan_error: None,
    }]));
    assert!(!app.is_enabled(&SourceId::pacman())); // space outlives a rescan (#22)
}

/// A cached brew index found no update for the rest; the header must not
/// claim they are current (#17).
#[test]
fn cached_index_list_does_not_call_the_rest_up_to_date() {
    let brew = |accurate| Source {
        id: SourceId::brew(),
        kind: SourceKind::Brew,
        available: true,
        last_scanned: Some(Utc::now()),
        accurate_updates: accurate,
        scan_error: None,
    };
    for (accurate, want) in [(false, "no update found"), (true, "up to date")] {
        let mut scan = scan_with_sources(vec![brew(accurate)]);
        scan.packages = vec![pkg("gcc", SourceId::brew()), pkg("xz", SourceId::brew())];
        scan.updates = vec![upd("gcc", SourceId::brew())];
        let mut app = App::new(scan, Theme::none(), AppOptions::test());
        app.dash_selected = Some(0);
        app.open_packages();
        app.pkg_sort = PkgSort::UpdatesFirst;
        let headers: Vec<_> = app
            .pkg_rows()
            .into_iter()
            .filter_map(|r| match r {
                PkgRow::Header(l, _) => Some(l),
                PkgRow::Pkg(_) => None,
            })
            .collect();
        assert_eq!(headers, ["pending updates", want]);
    }
}
#[test]
fn finished_scan_invalidates_package_history() {
    let mut a = history_app();
    assert!(!a.history_runs().is_empty());
    a.replace_scan(a.scan().clone());
    assert!(a.history_runs().is_empty());
}

/// The cache is an hour old: the old numbers are on screen while a scan runs,
/// marked, and nothing acts on them.
#[test]
fn an_old_scan_shows_at_once_and_is_marked_until_replaced() {
    let mut app = app();
    app.set_scanning(true);
    assert!(app.whole() && !app.scan_settled());
    let rows = app.rows();
    assert!(rows.iter().any(|r| r.installed.is_some()));
    assert!(
        rows.iter()
            .filter(|r| r.installed.is_some())
            .all(|r| r.stale)
    );
    app.replace_scan(scan_with_sources(three_sources()));
    assert!(app.rows().iter().all(|r| !r.stale));

    let mut cold = App::new(ScanResult::empty(), Theme::none(), AppOptions::test());
    cold.set_scanning(true);
    assert!(!cold.whole());
}

/// GIMP copied and checked; the cursor is on it.
fn copied_gimp() -> App {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.on_next();
    app.toggle_why();
    app.flip_migrate_direction(); // to flatpak: the native one goes
    let staged = StagedRemoval {
        report: app.migration_report().unwrap(),
        candidate: app.selected_overlap().unwrap().clone(),
        backup: None,
    };
    app.stage_removal(Some(staged));
    app.finish_migration(&sample_report());
    app
}

#[test]
fn removal_after_a_copy_stays_with_the_app_that_was_copied() {
    let mut app = copied_gimp();
    let before = app.removal_now().unwrap();
    // An app that sorts first moves every row down.
    let mut scan = overlap_scan();
    let mut chat = pkg("discord", SourceId::pacman());
    chat.install_reason = InstallReason::Explicit;
    let mut flat = pkg("com.discordapp.Discord", SourceId::flatpak());
    flat.description = Some("Discord".to_string());
    scan.packages.extend([chat, flat]);
    app.replace_scan(scan);
    assert_eq!(app.overlap_count(), 3);
    assert_eq!(app.selected_overlap().unwrap().display_name, "GIMP");
    assert!(app.is_migrate_open());
    assert_eq!(app.removal_now().unwrap(), before);
}

#[test]
fn removal_after_a_copy_asks_the_new_scan() {
    let mut app = copied_gimp();
    assert!(app.removal_now().is_ok());
    let Some(WhyReport::Found(why)) = app.removal_why() else {
        panic!("the review explains the removal")
    };
    assert_eq!(why.package, "gimp");
    let mut scan = overlap_scan();
    let mut needs = pkg("plugin", SourceId::pacman());
    needs.depends_on = vec!["gimp".into()];
    scan.packages.push(needs);
    app.replace_scan(scan);
    assert!(app.removal_now().unwrap_err().contains("needed by plugin"));
    app.set_scanning(true);
    assert!(app.removal_now().is_err(), "a scan is running");

    // The other install went away: this one is all there is.
    let mut app = copied_gimp();
    let mut scan = overlap_scan();
    scan.packages.truncate(3);
    app.replace_scan(scan);
    assert!(
        app.removal_now()
            .unwrap_err()
            .contains("no longer installed twice")
    );
}

#[test]
fn a_new_scan_keeps_an_open_report_on_its_package() {
    let mut scan = scan_with_sources(three_sources());
    scan.packages = ["bbb", "ccc"].map(|n| pkg(n, SourceId::pacman())).into();
    let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
    app.open_packages();
    app.toggle_why();
    let open = app.selected_package().unwrap().name.clone();
    scan.packages.insert(0, pkg("aaa", SourceId::pacman()));
    app.replace_scan(scan.clone());
    assert_eq!(app.selected_package().unwrap().name, open);
    assert_eq!(app.input_mode(), InputMode::Why);

    scan.packages.retain(|p| p.name != open);
    app.replace_scan(scan);
    assert_eq!(app.input_mode(), InputMode::Packages, "it is gone");
}

#[test]
fn a_failed_check_is_remembered_until_one_works() {
    let mut app = App::new(overlap_scan(), Theme::none(), AppOptions::test());
    app.set_scanning(true);
    app.fail_scan();
    assert!(app.check_failed());
    app.clear_flash();
    assert!(app.check_failed(), "a key press does not make it work");
    app.replace_scan(overlap_scan());
    assert!(!app.check_failed());
}

#[test]
fn a_new_scan_keeps_the_cursor_on_its_command() {
    let shadow = |bin: &str| analyzer::shadows::Shadow {
        bin: bin.into(),
        copies: Vec::new(),
        runs_dir: None,
    };
    let mut scan = scan_with_sources(three_sources());
    scan.shadows = vec![shadow("rg")];
    let mut app = App::new(scan.clone(), Theme::none(), AppOptions::test());
    app.open_overlaps();
    app.replace_scan_partial(scan.clone());
    scan.shadows.insert(0, shadow("fd"));
    app.replace_scan(scan);
    assert_eq!(app.selected_shadow().unwrap().bin, "rg");
}
