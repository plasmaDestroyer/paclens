//! Integration tests for the `paclens` binary's CLI contract.
//!
//! These run the compiled binary end to end. They stay deterministic by
//! exercising only behavior that does not depend on the host's packages
//! (`--version`, `--help`, not-yet-implemented subcommands), and redirect all
//! XDG dirs into a temp directory so config/cache/log files never touch the
//! real home directory. Scan-dependent behavior is covered by hermetic unit
//! tests with a mock CommandRunner.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Path to the binary under test, provided by Cargo for integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_paclens");

/// A unique temp dir used to sandbox XDG paths for one test.
fn sandbox(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paclens-it-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create sandbox");
    dir
}

/// Run the binary with XDG dirs pointed at `home`.
fn run(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .args(args)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"))
        .output()
        .expect("run paclens")
}

#[test]
fn version_flag_prints_version_and_succeeds() {
    let home = sandbox("version");
    let out = run(&home, &["--version"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(env!("CARGO_PKG_VERSION")),
        "stdout was: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn help_flag_prints_usage_and_succeeds() {
    let home = sandbox("help");
    let out = run(&home, &["--help"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Usage"), "stdout was: {stdout}");
    // Every planned subcommand should be advertised.
    for sub in ["status", "update", "why", "overlaps", "cleanup"] {
        assert!(stdout.contains(sub), "help missing subcommand: {sub}");
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn cleanup_prints_a_report_and_succeeds() {
    // Advisory + read-only, so safe against the host: it reports whatever this
    // machine has. `cleanup` was the last stubbed subcommand — every one now
    // has a headless equivalent, so nothing here should print "not
    // implemented" ever again.
    // `--all`: the compact form is one line on a machine with nothing to
    // clean (CI), so only the full report always names every section.
    let home = sandbox("cleanup");
    let out = run(&home, &["cleanup", "--all", "--no-color"]);
    assert!(out.status.success(), "cleanup should exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("not implemented"), "stderr was: {stderr}");
    assert!(stdout.contains("pacman cache"), "stdout was: {stdout}");
    assert!(stdout.contains("orphans"), "stdout was: {stdout}");
    assert!(!stdout.contains('\u{1b}'), "ANSI in no-color: {stdout:?}");
    // Advisory only: the report may never run anything itself.
    assert!(!stdout.contains("--noconfirm"), "stdout was: {stdout}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn overlaps_prints_a_report_and_succeeds() {
    // Advisory + read-only, so safe to run against the host: either overlaps
    // exist or the green "no overlaps detected" prints. Exit 0, escape-free.
    let home = sandbox("overlaps");
    let out = run(&home, &["overlaps", "--no-color"]);
    assert!(out.status.success(), "overlaps should exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("overlap"), "stdout was: {stdout}");
    assert!(!stdout.contains('\u{1b}'), "ANSI in no-color: {stdout:?}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn why_unknown_package_errors_cleanly() {
    let home = sandbox("why-missing");
    let out = run(
        &home,
        &["why", "definitely-not-a-real-package-xyz", "--no-color"],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no installed package is called"),
        "stderr was: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn transcript_without_a_recorded_run_errors_cleanly() {
    let home = sandbox("transcript-missing");
    let out = run(&home, &["transcript", "--no-color"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no pacman run recorded yet"),
        "stderr was: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn unknown_subcommand_is_rejected() {
    let home = sandbox("unknown");
    let out = run(&home, &["frobnicate"]);
    assert!(!out.status.success());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn status_no_color_is_plain_and_succeeds() {
    // `status` scans the host (or finds nothing on a non-Arch runner) and prints
    // the summary. With --no-color and captured (non-TTY) stdout, the output must
    // carry the headline and contain no ANSI escape codes.
    let home = sandbox("status");
    let out = run(&home, &["status", "--no-color"]);
    assert!(out.status.success(), "status should exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("SOURCE") || stdout.trim() == "No package sources to show.",
        "stdout was: {stdout}"
    );
    assert!(
        !stdout.contains('\u{1b}'),
        "no-color output must not contain ANSI escapes: {stdout:?}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn update_dry_run_prints_a_plan_and_succeeds() {
    // Dry run executes nothing. On a non-Arch runner the plan is empty
    // ("nothing to update"); either way it exits 0 and is escape-free.
    let home = sandbox("update");
    let out = run(&home, &["update", "--dry-run", "--no-color"]);
    assert!(out.status.success(), "update --dry-run should exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("would run") || stdout.contains("no source can be updated"),
        "stdout was: {stdout}"
    );
    assert!(
        !stdout.contains('\u{1b}'),
        "no-color output must not contain ANSI escapes: {stdout:?}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn filtered_updates_never_probe_npm() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("filtered-npm");
    for name in ["npm", "flatpak"] {
        let path = home.join(name);
        std::fs::write(&path, "#!/bin/sh\necho called >> \"$MARK\"\n")?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let marker = home.join("called");
    for args in [["--only", "flatpak"], ["--disable", "npm"]] {
        let out = Command::new(BIN)
            .args(["update", "--dry-run"])
            .args(args)
            .env("PATH", &home)
            .env("MARK", &marker)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("XDG_DATA_HOME", home.join("data"))
            .output()?;
        assert!(out.status.success() && !marker.exists(), "{out:?}");
    }
    std::fs::remove_dir_all(home)
}

#[test]
fn npm_dry_run_checks_the_real_module_directory() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("npm-prefix");
    let module = home.join("lib/node_modules/demo");
    std::fs::create_dir_all(&module)?;
    std::fs::create_dir(home.join("bin"))?;
    std::fs::write(module.join("package.json"), "{}")?;
    for (name, body) in [
        (
            "npm",
            r#"case "$1" in
prefix) echo "$TEST_PREFIX";;
root) echo "$TEST_PREFIX/lib/node_modules";;
*) exit 9;;
esac"#,
        ),
        (
            "pacman",
            r##"shift 2
for file do echo "error: No package owns $file" >&2; done
exit "$#""##,
        ),
    ] {
        let bin = home.join(name);
        std::fs::write(&bin, format!("#!/bin/sh\n{body}\n"))?;
        std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755))?;
    }
    let run = || {
        Command::new(BIN)
            .args(["update", "--dry-run", "--only", "npm"])
            .env("PATH", &home)
            .env("TEST_PREFIX", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("XDG_DATA_HOME", home.join("data"))
            .output()
    };
    let out = run()?;
    assert!(out.status.success(), "{out:?}");
    if unsafe { libc::geteuid() } != 0 {
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("npm update -g --prefix"),
            "{out:?}"
        );
    }
    std::fs::set_permissions(&module, std::fs::Permissions::from_mode(0o777))?;
    let out = run()?;
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("npm update"),
        "{out:?}"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("report-only"),
        "{out:?}"
    );
    std::fs::remove_dir_all(home)
}

#[test]
fn dry_run_wraps_a_selected_stub_in_hooks() -> std::io::Result<()> {
    use std::os::unix::fs::symlink;
    let home = sandbox("hook-preview");
    symlink("/bin/true", home.join("flatpak"))?;
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        r#"[update]
parallel=true
pre_commands=["echo PRE"]
post_commands=["echo POST"]
"#,
    )?;
    let out = Command::new(BIN)
        .args(["update", "--dry-run", "--only", "flatpak"])
        .env("PATH", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"))
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    let (before, after) = text.split_once("flatpak update").expect("flatpak preview");
    assert!(
        after.contains(" &\n"),
        "the config turns parallel on: {text}"
    );
    assert!(
        before.contains("/bin/sh -c 'echo PRE'") && after.contains("/bin/sh -c 'echo POST'"),
        "{text}"
    );
    std::fs::remove_dir_all(home)
}

#[test]
fn bare_update_refuses_to_execute_without_a_terminal() {
    // A bare `update` executes after a y/N prompt, which needs a real stdin.
    // With stdin captured (no TTY) it must refuse up front — before scanning,
    // before prompting, and long before running anything.
    let home = sandbox("update-no-tty");
    let out = run(&home, &["update", "--no-color"]);
    assert!(!out.status.success(), "must not exit 0 without a terminal");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("needs a terminal"), "stderr was: {stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("[Y/n]"),
        "must never reach the prompt: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn restart_refuses_without_a_terminal() {
    let home = sandbox("restart-no-tty");
    let out = run(&home, &["restart"]);
    assert!(!out.status.success());
    assert!(
        out.stdout.is_empty(),
        "it lists nothing it cannot ask about"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs a terminal"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn update_rejects_unknown_source() {
    let home = sandbox("update-bad-source");
    let out = run(&home, &["update", "--dry-run", "--source", "bogus"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown source"), "stderr was: {stderr}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn only_and_disable_reject_unknown_sources() {
    let home = sandbox("filter-bad-source");
    for flag in ["--only", "--disable"] {
        let out = run(&home, &["update", "--dry-run", flag, "pacman,bogus"]);
        assert!(!out.status.success(), "{flag}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("unknown source \"bogus\""),
            "{flag} stderr was: {stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn only_and_disable_together_are_refused_before_anything_runs() {
    let home = sandbox("filter-conflict");
    for args in [
        &["update", "--dry-run"][..],
        &["status"],
        &["status", "--check"],
    ] {
        let out = run(
            &home,
            &[args, &["--only", "pacman", "--disable", "flatpak"]].concat(),
        );
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("cannot be used with"), "{args:?}: {stderr}");
        assert!(out.stdout.is_empty(), "{args:?}: nothing may run");
    }
    let _ = std::fs::remove_dir_all(&home);
}

/// Run with PATH holding only fake tools: pacman and flatpak that print
/// nothing, and a checkupdates that reports one pacman update. Hermetic —
/// no real package manager is reachable, so nothing can run for real.
fn run_faked(home: &Path, args: &[&str]) -> std::process::Output {
    run_faked_color(home, args, true, "")
}

fn run_faked_color(
    home: &Path,
    args: &[&str],
    no_color: bool,
    pacman_body: &str,
) -> std::process::Output {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).expect("fake bin dir");
    for (name, body) in [
        ("pacman", pacman_body),
        (
            "flatpak",
            "[ \"$2\" = --app ] && printf 'org.demo.App\\tDemo\\t1\\tflathub\\tuser\\n'\n",
        ),
        ("sudo", ""),
        ("checkupdates", "echo 'foo 1-1 -> 2-1'\n"),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}exit 0\n")).expect("fake tool");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake tool");
    }
    Command::new(BIN)
        .args(no_color.then_some("--no-color"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", &bin)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"))
        .output()
        .expect("run paclens")
}

#[test]
fn the_filter_reaches_the_plan_the_status_table_and_check() {
    let home = sandbox("filter-faked");
    let text = |out: std::process::Output| String::from_utf8_lossy(&out.stdout).into_owned();

    let preview = run_faked(&home, &["update", "--dry-run"]);
    assert!(preview.stderr.is_empty(), "nothing but the plan");
    let all = text(preview);
    assert!(
        all.contains("pacman -Syu") && all.contains("flatpak update"),
        "{all}"
    );
    let off = text(run_faked(
        &home,
        &["update", "--dry-run", "--disable", "pacman"],
    ));
    assert!(
        !off.contains("pacman -Syu") && off.contains("flatpak update"),
        "{off}"
    );
    let only = text(run_faked(
        &home,
        &["update", "--dry-run", "--only", "pacman"],
    ));
    assert!(
        only.contains("pacman -Syu") && !only.contains("flatpak update"),
        "{only}"
    );

    // The first status scans the fakes and writes the cache; the narrowed
    // one reads it, drops pacman's row and update, and must not write back.
    let full = text(run_faked(&home, &["status"]));
    assert!(full.contains("1 update"), "{full}");
    let narrowed = text(run_faked(&home, &["status", "--disable", "pacman"]));
    assert!(
        !narrowed
            .lines()
            .any(|l| l.trim_start().starts_with("pacman ")),
        "{narrowed}"
    );
    assert!(
        narrowed
            .lines()
            .any(|l| l.trim_start().starts_with("flatpak "))
    );
    assert!(!narrowed.contains("1 update"), "{narrowed}");

    let check = |args: &[&str]| {
        let out = run_faked(&home, &[&["status", "--check"][..], args].concat());
        (
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            out.status.code(),
        )
    };
    // No AUR helper in the sandbox, but no AUR package either: nothing is
    // unknown, so the count is an answer.
    assert_eq!(
        check(&[]),
        ("1".to_string(), Some(1)),
        "cache kept the full scan"
    );
    assert_eq!(check(&["--disable", "pacman"]), ("0".to_string(), Some(0)));
    assert_eq!(check(&["--only", "pacman"]), ("1".to_string(), Some(1)));
    let bad = run_faked(&home, &["status", "--check", "--only", "bogus"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown source \"bogus\""));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn update_without_a_privilege_tool_exits_nonzero_and_names_the_skip() {
    use std::io::Read;
    for args in [vec!["update", "--only", "pacman"], vec!["update"]] {
        let home = sandbox(if args.len() > 1 {
            "no-tool-only"
        } else {
            "no-tool-mixed"
        });
        // Reuse the fake tools, then remove the only privilege tool. Nothing
        // on the host's PATH can be executed, even on the mixed-source run.
        assert!(run_faked(&home, &["update", "--dry-run"]).status.success());
        std::fs::remove_file(home.join("bin/sudo")).expect("remove fake sudo");
        // update requires a terminal; a pty reaches the real execution flow.
        let pair = portable_pty::native_pty_system()
            .openpty(Default::default())
            .expect("open pty");
        let mut cmd = portable_pty::CommandBuilder::new(BIN);
        cmd.args(["--no-color"]);
        cmd.args(&args);
        cmd.env_clear();
        cmd.env("HOME", &home);
        cmd.env("PATH", home.join("bin"));
        cmd.env("XDG_CONFIG_HOME", home.join("config"));
        cmd.env("XDG_CACHE_HOME", home.join("cache"));
        cmd.env("XDG_DATA_HOME", home.join("data"));
        let mut child = pair.slave.spawn_command(cmd).expect("run update on pty");
        drop(pair.slave);
        let mut text = String::new();
        pair.master
            .try_clone_reader()
            .expect("pty reader")
            .read_to_string(&mut text)
            .expect("read report");
        assert!(!child.wait().expect("wait update").success(), "{text}");
        assert!(
            text.contains("pacman could not run: no privilege tool found (sudo/doas/pkexec)"),
            "{text}"
        );
        assert!(
            text.lines().any(|line| line
                .split_whitespace()
                .take(3)
                .eq(["-", "pacman", "skipped"])),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(home);
    }
}

#[test]
fn check_without_a_cache_is_unknown_whatever_the_filter() {
    let home = sandbox("filter-check-nocache");
    let out = run(&home, &["status", "--check", "--disable", "bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "?");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn pacman_refusal_exits_nonzero_before_running() {
    let home = sandbox("pacman-refuse");
    let out = run(&home, &["pacman", "-Rns", "foo"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("refused"), "{stderr}");
    assert!(String::from_utf8_lossy(&out.stdout).is_empty());
}

#[test]
fn pacman_without_a_terminal_errors_cleanly() {
    let home = sandbox("pacman-notty");
    let out = run(&home, &["pacman", "-S", "foo"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs a terminal"));
}

#[test]
fn pacman_non_utf8_argument_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let home = sandbox("pacman-utf8");
    let out = Command::new(BIN)
        .args(["pacman", "-S", "--cachedir"])
        .arg(std::ffi::OsStr::from_bytes(b"/tmp/\xff"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"))
        .output()
        .expect("run paclens");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not UTF-8"));
}

fn json_stdout(out: &std::process::Output) -> serde_json::Value {
    assert!(out.status.success(), "{out:?}");
    assert!(!out.stdout.contains(&0x1b), "ANSI in {out:?}");
    let line = out.stdout.strip_suffix(b"\n").expect("trailing newline");
    assert!(!line.contains(&b'\n'), "expected exactly one line: {out:?}");
    serde_json::from_slice(line).expect("valid JSON output")
}

#[test]
fn json_why_reports_package_and_reverse_dependency_confidence() {
    let home = sandbox("json-why");
    let pacman_body = format!(
        "if [ \"$1\" = -Qi ]; then /bin/cat <<'PACKAGES'\n{}\n\n{}\nPACKAGES\nfi\n",
        include_str!("fixtures/pacman/qi_dep_package.txt").trim_end(),
        include_str!("fixtures/pacman/qi_firefox.txt").trim_end(),
    );
    let out = run_faked_color(
        &home,
        &["why", "bash", "--format", "json"],
        false,
        &pacman_body,
    );
    let json = json_stdout(&out);
    assert_eq!(json["schema"], 1);
    assert_eq!(json["command"], "why");
    assert_eq!(json["report"]["package"], "bash");
    assert_eq!(json["report"]["verdict"], "is_a_dependency");
    assert_eq!(json["report"]["confidence"], "confirmed");
    assert_eq!(json["report"]["tree"][0]["name"], "firefox");
    assert_eq!(json["report"]["tree"][0]["confidence"], "confirmed");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn json_commands_emit_one_plain_object_for_errors_too() {
    let home = sandbox("json-commands");
    // Dark is the default theme. No force-color switch exists; Styles gates
    // ANSI on is_terminal(), and output() captures a pipe. Omit --no-color
    // here so this covers the default path as well as JSON's own suppression.
    for command in ["status", "overlaps", "cleanup"] {
        let out = run_faked_color(&home, &[command, "--format", "json"], false, "");
        let json = json_stdout(&out);
        assert_eq!(json["schema"], 1);
        assert_eq!(json["command"], command);
    }
    // Fake tools install no packages: the missing-name contract is tested.
    let out = run_faked_color(
        &home,
        &["why", "missing-json-package", "--format", "json"],
        false,
        "",
    );
    // The words for a person stay on stderr; stdout has its one object.
    let error = |out: &std::process::Output, code: i32| {
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert_eq!(out.stdout.iter().filter(|b| **b == b'\n').count(), 1);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON error");
        assert_eq!(json["error"]["code"], code);
        json
    };
    let json = error(&out, 5);
    assert_eq!(
        (&json["command"], &json["error"]["kind"]),
        (&"why".into(), &"not_found".into())
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("no installed package is called"));
    let out = run(&home, &["status", "--check", "--format", "json"]);
    assert_eq!(error(&out, 2)["command"], "status");
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be used with"));
    error(
        &run(&home, &["status", "--format", "json", "--only", "nope"]),
        2,
    );
    // Not asked for: no JSON.
    let out = run(&home, &["why", "--bogus"]);
    assert_eq!((out.status.code(), out.stdout.len()), (Some(2), 0));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn json_status_filters_sources_and_updates_before_serializing() {
    let home = sandbox("json-filter");
    for (flag, keep_pacman) in [("--disable", false), ("--only", true)] {
        let out = run_faked(&home, &["status", "--format", "json", flag, "pacman"]);
        let json = json_stdout(&out);
        let sources = json["sources"].as_array().expect("source array");
        if keep_pacman {
            assert_eq!(sources.len(), 1);
            assert_eq!(sources[0]["id"], "pacman");
            assert_eq!(sources[0]["updates"], 1);
            assert_eq!(json["updates"][0]["package_name"], "foo");
        } else {
            assert!(!sources.is_empty());
            assert!(sources.iter().all(|s| s["id"] != "pacman"));
            assert!(json["updates"].as_array().expect("update array").is_empty());
        }
    }
    let _ = std::fs::remove_dir_all(&home);
}
#[test]
fn read_only_log_directory_stops_only_update() {
    let home = sandbox("readonly-log");
    let dir = home.join("data/paclens");
    std::fs::create_dir_all(&dir).expect("log sandbox");
    std::os::unix::fs::symlink("/sys", dir.join("logs")).expect("log sandbox");
    let out = run(&home, &["update", "--dry-run"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot open log file"));
    let out = run(&home, &["status", "--format", "json"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("logging disabled"), "{err}");
    assert_ne!(out.status.code(), Some(101), "{err}");
    assert!(serde_json::from_slice::<serde_json::Value>(&out.stdout).is_ok());
    std::fs::remove_dir_all(home).expect("log sandbox");
}
#[test]
fn background_refreshes_cache_without_update() {
    let home = sandbox("background");
    let out = run_faked(&home, &["background"]);
    assert!(out.status.success(), "{out:?}");
    assert!(home.join("cache/paclens/scan.toml").is_file());
    assert!(out.stdout.is_empty());
    std::fs::remove_dir_all(home).expect("cleanup");
}

#[test]
fn pipx_fixture_reaches_status_and_unprivileged_plan() {
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("pipx");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let path = bin.join("pipx");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pipx");
    std::fs::write(
        &path,
        format!(
            r#"#!/bin/sh
case "$*" in
"list --skip-maintenance --json") /usr/bin/cat "{0}/list.json" ;;
"list --skip-maintenance --json --outdated") /usr/bin/cat "{0}/old.json" ;;
*) exit 88 ;;
esac
"#,
            fixtures.display()
        ),
    )
    .expect("stub");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let status = run_faked(&home, &["status", "--only", "pipx", "--format", "json"]);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).expect("status JSON");
    assert_eq!(json["sources"][0]["updates"], 1, "{json}");
    let plan = run_faked(&home, &["update", "--only", "pipx", "--dry-run"]);
    let text = String::from_utf8_lossy(&plan.stdout);
    assert!(
        text.contains("pipx upgrade-all") && !text.contains("sudo"),
        "{text}"
    );
    let stub = std::fs::read_to_string(&path)
        .expect("stub")
        .replace("/list.json", "/broken.json")
        .replace("/old.json", "/stale.json");
    std::fs::write(path, stub).expect("broken stub");
    let status = run_faked(
        &home,
        &["--refresh", "status", "--only", "pipx", "--format", "json"],
    );
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).expect("status JSON");
    let source = &json["sources"][0];
    assert_eq!(source.get("updates"), Some(&serde_json::Value::Null));
    assert!(
        source["scan_error"]
            .as_str()
            .is_some_and(|e| e.contains("cowsay: invalid Python interpreter"))
    );
    std::fs::remove_dir_all(home).expect("cleanup");
}

fn isolated(home: &Path) -> Command {
    let mut c = Command::new(BIN);
    c.current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", home.join("bin"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .stdout(std::process::Stdio::piped());
    c
}

#[test]
fn one_cache_follows_reader_path_and_cwd() {
    let home = sandbox("reader-path");
    assert!(run_faked(&home, &["background"]).status.success());
    let file = home.join("cache/paclens/scan.toml");
    let mut scan: toml::Value =
        toml::from_str(&std::fs::read_to_string(&file).expect("cache")).expect("scan");
    let mut copies = vec![];
    for dir in ["bin", "other", ""] {
        let d = home.join(dir);
        std::fs::create_dir_all(&d).expect("dir");
        std::os::unix::fs::symlink("/bin/true", d.join("sample")).expect("executable");
        if !dir.is_empty() {
            copies.push(serde_json::json!({"source":dir,"dir":d,"on_path":false}));
        }
    }
    scan["shadows"] = toml::Value::try_from(serde_json::json!([{"bin":"sample","copies":copies}]))
        .expect("shadows");
    std::fs::write(&file, toml::to_string(&scan).expect("toml")).expect("save");
    use std::os::unix::fs::PermissionsExt;
    let blocked = home.join("blocked");
    std::fs::create_dir(&blocked).expect("dir");
    let sample = blocked.join("sample");
    std::fs::write(&sample, "").expect("file");
    std::fs::set_permissions(&sample, std::fs::Permissions::from_mode(0o001)).expect("mode");
    // Root can execute with any execute bit set.
    let first = if std::fs::metadata(&sample).expect("stat").uid() == 0 {
        "blocked"
    } else {
        "bin"
    };
    use std::os::unix::fs::MetadataExt;
    for (path, winner) in [
        ("blocked:bin", first),
        ("./bin:other", "bin"),
        ("other:bin", "other"),
        (":bin", ""),
    ] {
        let out = isolated(&home)
            .env("PATH", path)
            .args(["status", "--format", "json"])
            .output()
            .expect("status");
        let j: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
        assert_eq!(
            j["shadows"][0]["runs_dir"],
            home.join(winner)
                .canonicalize()
                .expect("dir")
                .to_string_lossy()
                .as_ref(),
            "{j}"
        );
    }
    std::fs::remove_dir_all(home).expect("cleanup");
}

#[test]
fn timer_and_interactive_checks_trace_only_queries_and_publish_complete_scans() {
    use std::os::unix::fs::PermissionsExt;
    // What the unit `timer on` writes gives checkupdates (src/cli/timer.rs).
    let db = "paclens-checkupdates";
    let home = sandbox("timer-race");
    assert!(isolated(&home).args(["status", "--check"]).status().is_ok());
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    for tool in ["pacman", "flatpak", "checkupdates", "sudo", "paru"] {
        let file = bin.join(tool);
        std::fs::write(
            &file,
            format!(
                r#"#!/bin/sh
echo "{tool} $*" >> "$HOME/$WHO.trace"
if [ "{tool}" = checkupdates ]; then
echo "$CHECKUPDATES_DB" > "$HOME/$WHO.db"
echo "$WHO 1-1 -> 2-1"
fi
"#
            ),
        )
        .expect("stub");
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let start = |name: &str, args: &[&str]| {
        isolated(&home)
            .env("WHO", name)
            .env(
                "CHECKUPDATES_DB",
                home.join(if name == "timer" { db } else { "interactive" }),
            )
            .args(args)
            .spawn()
            .expect("spawn")
    };
    let timer = start("timer", &["background"]);
    let cli = start("cli", &["--refresh", "status", "--format", "json"]);
    assert!(timer.wait_with_output().expect("timer").status.success());
    let out = cli.wait_with_output().expect("cli");
    assert!(out.status.success());
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json["updates"][0]["package_name"], "cli");
    let read = |file: &str| std::fs::read_to_string(home.join(file)).expect("read");
    assert_ne!(read("timer.db"), read("cli.db"));
    let trace = read("timer.trace");
    assert!(trace.contains("checkupdates --nocolor"));
    for line in trace.lines() {
        assert!(
            matches!(
                line,
                "pacman -Qi" | "pacman -Sl" | "pacman -Qm" | "checkupdates --nocolor" | "paru -Qua"
            ) || line.starts_with("flatpak list ")
                || line.starts_with("flatpak remote-ls ")
                || line.starts_with("pacman -Qo "),
            "{trace}"
        );
    }
    let saved: toml::Value =
        toml::from_str(&read("cache/paclens/scan.toml")).expect("complete scan");
    let updates = saved["updates"].as_array().expect("updates");
    assert_eq!(updates.len(), 1);
    assert!(matches!(
        updates[0]["package_name"].as_str(),
        Some("timer" | "cli")
    ));
    std::fs::remove_dir_all(home).expect("cleanup");
}

#[test]
fn check_rejects_schema_21_with_pending_update() {
    let home = sandbox("schema-21");
    let dir = home.join("cache/paclens");
    std::fs::create_dir_all(&dir).expect("cache");
    let data = include_str!("fixtures/schema21.toml");
    let scan: toml::Value = toml::from_str(data).expect("valid old scan");
    assert_eq!(scan["updates"].as_array().expect("updates").len(), 1);
    std::fs::write(dir.join("scan.toml"), data).expect("write");
    let out = run(&home, &["status", "--check"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"?\n");
    std::fs::remove_dir_all(home).expect("cleanup");
}

#[test]
fn fresh_and_cached_path_skip_owner_blocked_executable() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let home = sandbox("fresh-access");
    let cargo = home.join(".cargo/bin");
    let brew = home.join("brew/bin");
    let blocked = home.join("blocked");
    for dir in [&cargo, &brew, &blocked, &home.join("brew/Cellar/tool")] {
        std::fs::create_dir_all(dir).expect("fixture dir");
    }
    symlink("/bin/true", cargo.join("rustup")).expect("rustup");
    symlink("rustup", cargo.join("rg")).expect("proxy");
    symlink("/bin/true", home.join("brew/Cellar/tool/rg")).expect("formula");
    symlink("../Cellar/tool/rg", brew.join("rg")).expect("brew");
    let file = blocked.join("rg");
    std::fs::write(&file, "").expect("file");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o001)).expect("mode");
    let expected = if file.metadata().expect("stat").uid() == 0 {
        &blocked
    } else {
        &cargo
    };
    for fresh in [true, false] {
        let mut cmd = isolated(&home);
        cmd.env(
            "PATH",
            std::env::join_paths([&blocked, &cargo, &brew]).expect("path"),
        )
        .env("HOMEBREW_PREFIX", home.join("brew"))
        .args(["status", "--format", "json"]);
        if fresh {
            cmd.arg("--refresh");
        }
        let out = cmd.output().expect("status");
        let j: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
        assert_eq!(
            j["shadows"][0]["runs_dir"],
            expected.to_string_lossy().as_ref(),
            "fresh={fresh}: {j}"
        );
    }
    std::fs::remove_dir_all(home).expect("cleanup");
}

#[test]
fn ownership_failure_survives_cache_without_failing_update_counts() -> anyhow::Result<()> {
    use std::os::unix::fs::symlink;
    let home = sandbox("ownership-failure");
    let dir = home.join(".cargo/bin");
    std::fs::create_dir_all(&dir).expect("cargo");
    symlink("/bin/true", dir.join("rustup")).expect("proxy");
    symlink("rustup", dir.join("sh")).expect("command also in /usr/bin");
    symlink("rustup", dir.join("true"))?;
    let mixed = r#"if [ "$1" = -Qo ]; then
echo '/usr/bin/sh is owned by bash 5.3.20-1'
echo 'error: No package owns /usr/bin/true' >&2
exit 1
fi
"#;
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin)?;
    let pacman = bin.join("pacman");
    std::fs::write(&pacman, format!("#!/bin/sh\n{mixed}exit 0\n"))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(pacman, std::fs::Permissions::from_mode(0o755))?;
    let out = isolated(&home)
        .env("HOMEBREW_PREFIX", home.join("empty"))
        .args(["overlaps", "--refresh", "--format", "json"])
        .output()?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(json["incomplete_sources"], serde_json::json!([]));
    assert_eq!(json["shadows"][0]["bin"], "sh");
    let fail = "if [ \"$1\" = -Qo ]; then exit 2; fi\n";
    let out = run_faked_color(&home, &["overlaps", "--refresh"], true, fail);
    assert!(String::from_utf8_lossy(&out.stdout).contains("overlap check incomplete (pacman)"));
    let out = run_faked_color(&home, &["overlaps", "--format", "json"], true, fail);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(json["incomplete_sources"], serde_json::json!(["pacman"]));
    let out = run_faked_color(
        &home,
        &["status", "--check", "--only", "pacman"],
        true,
        fail,
    );
    assert_eq!(out.stdout, b"1\n");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn flatpak_remote_failure_keeps_overlap_inventory_complete() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("remote-only");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin)?;
    let file = bin.join("flatpak");
    std::fs::write(
        &file,
        "#!/bin/sh\nif [ \"$1\" = remote-ls ]; then exit 9; fi\nexit 0\n",
    )?;
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755))?;
    let out = isolated(&home)
        .args(["overlaps", "--refresh", "--format", "json"])
        .output()?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(json["incomplete_sources"], serde_json::json!([]));
    let out = isolated(&home)
        .args(["status", "--check", "--only", "flatpak"])
        .output()?;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"0+\n");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn status_collects_the_private_database_estimate() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("scan-estimate");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pacman");
    for (name, body) in [
        (
            "pacman",
            r#"case "$*" in
-Qi) /usr/bin/cat "$FIX/qi_dep_package.txt" ;;
"-Si --dbpath $CHECKUPDATES_DB -- bash") /usr/bin/cat "$FIX/si_bash.txt" ;;
esac"#,
        ),
        ("checkupdates", "echo 'bash 5.3.9-2 -> 5.3.20-1'"),
        (
            "pacman-conf",
            r#"case "$1" in
CacheDir) printf '/first\n/second\n' ;;
RootDir) echo / ;;
esac"#,
        ),
        (
            "df",
            r#"case "$*" in
"-B1 --output=source,avail -- /first"|"-B1 --output=source,avail -- /") /usr/bin/cat "$FIX/df_source.txt" ;;
esac"#,
        ),
    ] {
        let path = home.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let result = Command::new(BIN)
        .args(["status", "--format", "json"])
        .env_clear()
        .env("HOME", &home)
        .env("PATH", &home)
        .env("FIX", fixtures)
        .env("CHECKUPDATES_DB", home.join("private"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .output()?;
    let status: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    let estimate = &status["pacman_estimate"];
    assert!(
        estimate["download_upper_bytes"]
            .as_u64()
            .is_some_and(|n| n > 0),
        "{status}"
    );
    assert_eq!(estimate["shared_filesystem"], true);
    assert_eq!(estimate["measured_cache_dir"], "/first");
    std::fs::remove_dir_all(home)
}

/// Run the TUI on a pty with only `home/bin` on PATH. Each step waits for its
/// text on the screen, then types its keys. Gives back everything printed.
/// Keys after `small:` come while the window is too small to show anything.
fn drive_tui(
    home: &std::path::Path,
    steps: &[(&str, &str)],
) -> anyhow::Result<(Vec<u8>, portable_pty::ExitStatus)> {
    drive(home, &[], steps)
}

fn drive(
    home: &std::path::Path,
    args: &[&str],
    steps: &[(&str, &str)],
) -> anyhow::Result<(Vec<u8>, portable_pty::ExitStatus)> {
    use std::{
        io::{Read, Write},
        sync::mpsc,
        time::{Duration, Instant},
    };
    let pair = portable_pty::native_pty_system().openpty(portable_pty::PtySize {
        rows: 30,
        cols: 110,
        ..Default::default()
    })?;
    let mut cmd = portable_pty::CommandBuilder::new(BIN);
    cmd.args(args);
    cmd.env_clear();
    cmd.env("TERM", "xterm-256color");
    cmd.env("HOME", home);
    cmd.env("PATH", home.join("bin"));
    cmd.env("XDG_CONFIG_HOME", home.join("config"));
    cmd.env("XDG_DATA_HOME", home.join("data"));
    cmd.env("XDG_CACHE_HOME", home.join("cache"));
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut screen = vt100::Parser::new(30, 110, 0);
    let mut raw = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    for (expected, key) in steps {
        while !screen.screen().contents().contains(expected) {
            let Ok(bytes) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            else {
                let _ = child.kill();
                let _ = child.wait();
                panic!("missing {expected}: {}", screen.screen().contents());
            };
            screen.process(&bytes);
            raw.extend(bytes);
        }
        let Some(hidden) = key.strip_prefix("small:") else {
            writer.write_all(key.as_bytes())?;
            continue;
        };
        let size = |rows, cols| portable_pty::PtySize {
            rows,
            cols,
            ..Default::default()
        };
        pair.master.resize(size(8, 38))?;
        writer.write_all(hidden.as_bytes())?;
        std::thread::sleep(Duration::from_millis(400));
        writer.write_all(hidden.as_bytes())?;
        std::thread::sleep(Duration::from_millis(400));
        pair.master.resize(size(30, 110))?;
        // crossterm leaves a key that arrives along with a resize unread
        // until the next one.
        std::thread::sleep(Duration::from_millis(400));
    }
    Ok((raw, child.wait()?))
}

#[test]
fn tui_wires_title_prompt_and_post_update_review() -> anyhow::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = sandbox("tui-wiring");
    let bin = home.join("bin");
    std::fs::create_dir(&bin)?;
    symlink("/bin/sh", bin.join("sh"))?;
    let pipx = bin.join("pipx");
    std::fs::write(
        &pipx,
        r#"#!/bin/sh
case "$1" in
list) printf '{"venvs":{}}\n' ;;
upgrade-all) printf 'Proceed? [Y/n] '; read -r reply ;;
*) exit 9 ;;
esac
"#,
    )?;
    std::fs::set_permissions(pipx, std::fs::Permissions::from_mode(0o755))?;
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(config.join("demo.pacnew"), "")?;
    std::fs::write(
        config.join("config.toml"),
        format!(
            "[cleanup]\nconfig_dirs = [\"{}\"]\n[scan]\narch_news=false\nmirror_check=false\nstale_services=false\n",
            config.display()
        ),
    )?;
    let (raw, status) = drive_tui(
        &home,
        &[
            ("1 scan failed", "u"),
            ("any other key cancels", ""),
            ("pipx upgrade-all", "u"),
            ("input needed", "y\r"),
            ("Finished", "\r"),
            ("config leftovers", "q"),
        ],
    )?;
    let text = String::from_utf8_lossy(&raw);
    let (_, after_push) = text.split_once("\x1b[22;2t").expect("title push");
    let (during, _) = after_push
        .split_once("\x1b[23;2t")
        .expect("title pop before quit");
    assert!(during.contains("\x1b]2;paclens · pipx"));
    assert!(status.success());
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// A question nobody can see takes no answer: not in the moment before the
/// small window is drawn, not after it.
#[test]
fn a_window_too_small_for_the_question_answers_nothing() -> anyhow::Result<()> {
    let home = sandbox("small-window");
    stubs(
        &home,
        &[(
            "pipx",
            r#"case "$1" in
list) printf '{"venvs":{}}\n' ;;
upgrade-all) printf 'Proceed? [Y/n] '; read -r a; echo "[$a]" > "$HOME/answer" ;;
esac"#,
        )],
    )?;
    std::os::unix::fs::symlink("/bin/sh", home.join("bin/sh"))?;
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        "[scan]\narch_news=false\nmirror_check=false\nstale_services=false\n",
    )?;
    let (_, status) = drive_tui(
        &home,
        &[
            ("1 scan failed", "u"),
            ("any other key cancels", ""),
            ("pipx upgrade-all", "u"),
            ("input needed", "small:n\r"),
            ("input needed", "y\r"),
            ("Finished", "\x03"),
        ],
    )?;
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(home.join("answer"))?, "[y]\n");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn dashboard_authentication_and_plan_stay_out_of_passthrough() -> anyhow::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = sandbox("dashboard-password");
    let bin = home.join("bin");
    std::fs::create_dir(&bin)?;
    symlink("/bin/sh", bin.join("sh"))?;
    for (name, body) in [
        (
            "sudo",
            r#"case "$1" in
-v)
    /usr/bin/stty -echo
    printf '[sudo] password for demo: '; read -r first
    printf '\nSorry, try again.\n[sudo] password for demo: '; read -r second
    /usr/bin/stty echo; echo
    [ "$first" = wrong-key ] && [ "$second" = private-key ] ;;
-n|-k) exit 0 ;;
*) exec "$@" ;;
esac"#,
        ),
        (
            "pacman",
            r#"[ "$1" = -Qi ] && printf 'Name : demo\nVersion : 1\n'
[ "$1" = -Syu ] || exit 0
echo ':: Starting full system upgrade...'
echo 'Package (1)  Old Version  New Version'
echo 'extra/demo 1 2 0 MiB'
printf ':: Proceed with installation? [Y/n] '; read -r a
[ -z "$a" ] || exit 1
printf '[sudo] password for demo: '; read -r reply
[ "$reply" = manual ]"#,
        ),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        "[scan]\narch_news=false\nmirror_check=false\nstale_services=false\n",
    )?;
    let (raw, status) = drive_tui(
        &home,
        &[
            ("no known updates", "u"),
            ("sudo pacman -Syu", "u"),
            ("sudo: input needed", "wrong-key"),
            ("password for demo: *********", "\r"),
            ("Sorry, try again.", "private-key\r"),
            // Enter alone is yes, as in pacman itself.
            ("enter yes", "\r"),
            ("pacman: input needed", ""),
            ("password for demo:", "manual\r"),
            ("Finished", "\x03"),
        ],
    )?;
    assert!(status.success());
    for secret in ["private-key", "wrong-key"] {
        assert!(!String::from_utf8_lossy(&raw).contains(secret));
        for root in ["cache", "data"] {
            for path in walk(&home.join(root)) {
                assert!(!std::fs::read_to_string(path).is_ok_and(|s| s.contains(secret)));
            }
        }
    }
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// Full auto end to end: the routine question is answered without a key, a
/// replacement and both hooks still wait for one, and the log has the answer (#27).
#[test]
fn full_auto_answers_pacman_and_stops_for_a_replacement() -> anyhow::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = sandbox("full-auto");
    let bin = home.join("bin");
    std::fs::create_dir(&bin)?;
    symlink("/bin/sh", bin.join("sh"))?;
    for (name, body) in [
        // `sudo -v` primes; anything else runs the command as a child.
        ("sudo", "case \"$1\" in -*) exit 0;; esac\n\"$@\"\nexit $?"),
        (
            "pacman",
            r#"case "$1" in
hook) printf ':: Proceed with installation? [Y/n] '; read -r a; echo "$2=$a" ;;
-Syu)
  printf ':: Replace a with extra/b? [Y/n] '; read -r one
  printf ':: Proceed with installation? [Y/n] '; read -r two
  echo "replace=$one proceed=$two" ;;
-Q*) exit 0 ;;
*) exit 1 ;;
esac"#,
        ),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        "[update]\nauto_answer = true\npre_commands = [\"pacman hook pre\"]\npost_commands = [\"pacman hook post\"]\n[scan]\narch_news=false\nmirror_check=false\nstale_services=false\n",
    )?;
    drive_tui(
        &home,
        &[
            ("1 scan failed", "u"),
            ("any other key cancels", ""),
            ("sudo pacman -Syu", "u"),
            // The same words from the user's own hook are not answered.
            ("pre-hook: input needed", "n\r"),
            ("pacman: input needed", "n\r"),
            ("post-hook: input needed", "\x1bOS"), // F4: the whole terminal
            ("pre=n", ""),
            // No key in between: `y` came from full auto.
            ("replace=n proceed=y", ""),
            ("waiting for you", "n\r"),
            // The result takes the screen back, maybe before the last line shows.
            ("Finished", "\x1bOS"),
            ("post=n", "\x03"),
        ],
    )?;
    let found = walk(&home.join("data")).into_iter().any(|p| {
        std::fs::read_to_string(p)
            .is_ok_and(|t| t.contains("pacman asked") && t.contains("answered y"))
    });
    assert!(found, "no answer in the log");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// A pacman that fails in the dashboard: `p` shows the prompt with its output,
/// `y` copies exactly that, and the shell prints the same (#84).
#[test]
fn a_failed_run_becomes_a_prompt_in_the_dashboard_and_the_shell() -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("ai-prompt");
    let bin = home.join("bin");
    std::fs::create_dir(&bin)?;
    std::os::unix::fs::symlink("/bin/sh", bin.join("sh"))?;
    for (name, body) in [
        ("sudo", "[ \"$1\" = -v ] && exit 0\n\"$@\""),
        (
            "pacman",
            "[ \"$1\" = -Qi ] && printf 'Name : a\\nVersion : 1\\n'\n[ \"$1\" = -Syu ] || exit 0\necho 'error: failed to prepare transaction (could not satisfy dependencies)'\necho ':: installing a (2-1) breaks dependency b'\nexit 1",
        ),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        "[scan]\narch_news=false\nmirror_check=false\nstale_services=false\n",
    )?;
    let (raw, _) = drive_tui(
        &home,
        &[
            ("no known updates", "u"),
            ("any other key cancels", ""),
            ("sudo pacman -Syu", "u"),
            ("Update failed", ""),
            ("failed to prepare transaction", "p"),
            ("breaks dependency b", "y"),
            ("Sent to the clipboard", "q"),
            ("Update failed", "\r"),
            ("p for an AI prompt", "q"),
        ],
    )?;
    let raw = String::from_utf8_lossy(&raw);
    let (_, coded) = raw.split_once("\x1b]52;c;").expect("copied");
    let (coded, _) = coded.split_once('\x07').expect("whole");
    let mut decode = Command::new("base64")
        .arg("-d")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    decode
        .stdin
        .take()
        .expect("stdin")
        .write_all(coded.as_bytes())?;
    let copied = String::from_utf8(decode.wait_with_output()?.stdout)?;

    let shell = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .output()
    };
    let out = shell(&["transcript", "--prompt"])?;
    assert!(out.status.success(), "{out:?}");
    let printed = String::from_utf8(out.stdout)?;
    let without_time = |t: &str| t.split("\n- written ").next().map(String::from);
    assert_eq!(without_time(&copied), without_time(&printed));
    assert!(
        copied.contains("- pacman: sudo pacman -Syu — exit 1\n````text\nerror: failed"),
        "{copied}"
    );
    let kept = String::from_utf8(shell(&["transcript"])?.stdout)?;
    assert!(
        kept.starts_with("error: failed") && kept.trim_end().ends_with("dependency b"),
        "{kept:?}"
    );
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// The path goes into the commands paclens starts, as it is or not at all.
#[test]
fn a_config_path_that_cannot_be_passed_on_is_refused() -> anyhow::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let home = sandbox("config-utf8");
    let path = home.join(std::ffi::OsStr::from_bytes(b"\xff.toml"));
    std::fs::write(&path, "")?;
    let out = Command::new(BIN)
        .arg("--config")
        .arg(&path)
        .args(["update", "--dry-run"])
        .output()?;
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not UTF-8"), "{err}");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// Nothing new in the log since the run began: nothing to restart for, and
/// without knowing where it began, the same.
#[test]
fn automatic_restarts_need_packages_from_this_run() -> anyhow::Result<()> {
    let home = sandbox("restart-auto");
    let mark = std::fs::metadata("/var/log/pacman.log").map(|m| {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}", m.ino(), m.len())
    });
    for (from, why) in [
        (None, "cannot tell"),
        (Some("1:1".to_string()), "cannot tell"),
        (mark.ok(), "no packages changed"),
    ] {
        if from.is_none() && why != "cannot tell" {
            continue; // no pacman here
        }
        let out = Command::new(BIN)
            .args(["restart", "--auto"])
            .env_clear()
            .envs(from.map(|from| ("PACLENS_LOG_FROM", from)))
            .env("HOME", &home)
            .env("PATH", home.join("bin"))
            .output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(why), "{out:?}");
    }
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// The same in the shell: pacman under its view and paru on the terminal are
/// both answered, while hooks, a replacement and paru's review are not (#27).
#[test]
fn shell_full_auto_answers_pacman_and_paru_only() -> anyhow::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = sandbox("shell-full-auto");
    let bin = home.join("bin");
    std::fs::create_dir(&bin)?;
    symlink("/bin/bash", bin.join("bash"))?;
    for (name, body) in [
        // `-v` primes or refreshes; `-n` alone goes in front of a command.
        (
            "sudo",
            "[ \"$1\" = -n ] && shift\n[ \"$1\" = -v ] && exit 0\n\"$@\"\nexit $?",
        ),
        (
            "pacman",
            r#"ask() { printf ':: Proceed with installation? [Y/n] '; }
case "$1" in
hook) ask; read -r -t 1.5 a; echo "$2=[$a]" ;;
-Syu)
  printf ':: Replace a with extra/b? [Y/n] '; read -r one
  ask; read -r two
  echo "replace=$one proceed=$two" ;;
-U) ask; read -r a; echo "nested=$a" ;;
-Q*) exit 0 ;;
*) exit 1 ;;
esac"#,
        ),
        (
            "paru",
            r#"[ "$1" = -Syu ] || exit 0
printf ':: Proceed to review? [Y/n]: '; read -r one
printf ':: Proceed with installation? [Y/n]: '; read -r two
sudo pacman -U x
echo "review=$one paru=$two""#,
        ),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/bash\n{body}\n"))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        "[update]\npre_commands = [\"pacman hook pre\"]\npost_commands = [\"pacman hook post\"]\n",
    )?;
    let (raw, status) = drive(
        &home,
        &["update", "--auto"],
        &[
            ("Turn on full auto for this run? [y/N]", "y\r"),
            ("pre=[]", ""),
            ("Replace a with extra/b?", "n\r"),
            ("Proceed to review?", "n\r"),
            ("nested=y", ""),
            ("review=n paru=y", ""),
            ("post=[]", ""),
        ],
    )?;
    let text = String::from_utf8_lossy(&raw);
    assert!(status.success(), "{text}");
    let files = walk(&home);
    let read = |end: &str| -> String {
        let of = files.iter().filter(|p| p.to_string_lossy().ends_with(end));
        of.filter_map(|p| std::fs::read_to_string(p).ok()).collect()
    };
    let transcript = read("pacman-last.out");
    assert!(transcript.contains("replace=n proceed=y"), "{transcript}");
    let log = read(".log");
    assert_eq!(log.matches("pacman asked").count(), 2, "{log}");
    assert_eq!(log.matches("paru asked").count(), 1, "{log}");
    assert!(
        !files.iter().any(|p| p.to_string_lossy().contains(".auto-")),
        "the step file is gone"
    );

    // Anything but yes runs nothing.
    let (raw, status) = drive(
        &home,
        &["update", "--auto"],
        &[
            ("Turn on full auto for this run? [y/N]", "\r"),
            ("nothing ran", ""),
        ],
    )?;
    assert!(status.success());
    assert!(!String::from_utf8_lossy(&raw).contains("pre="));
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// A step in the background could draw pacman's question over another one, so
/// it has no terminal; ^C still ends it with the run (#27).
#[test]
fn a_parallel_step_has_no_terminal_and_still_ends_on_ctrl_c() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("parallel-no-tty");
    let bin = home.join("bin");
    std::fs::create_dir(&bin)?;
    let pipx = bin.join("pipx");
    let stub = |body: &str| -> std::io::Result<()> {
        std::fs::write(
            &pipx,
            format!("#!/bin/bash\n[ \"$1\" = upgrade-all ] || exit 0\n{body}\n"),
        )?;
        std::fs::set_permissions(&pipx, std::fs::Permissions::from_mode(0o755))
    };
    let args = ["update", "--parallel", "--only", "pipx"];
    stub("(echo DRAWN >/dev/tty) 2>/dev/null || echo no terminal")?;
    let (raw, status) = drive(&home, &args, &[("no terminal", "")])?;
    assert!(status.success());
    assert!(!String::from_utf8_lossy(&raw).contains("DRAWN"));

    stub("echo > \"$HOME/started\"; /usr/bin/sleep 1; echo > \"$HOME/outlived\"")?;
    let (_, status) = drive(&home, &args, &[("pipx upgrade-all &", "\x03")])?;
    assert!(!status.success());
    std::thread::sleep(std::time::Duration::from_millis(1300));
    assert!(!home.join("outlived").exists(), "it outlived the run");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// ^C in the helper ends a full auto run like any other, but only once the
/// helper has cleaned up after itself (#27).
#[test]
fn ctrl_c_in_the_helper_waits_for_it_and_stops_the_run() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("shell-full-auto-int");
    let bin = home.join("bin");
    std::fs::create_dir(&bin)?;
    // Without a pacman there is no AUR source.
    std::os::unix::fs::symlink("/usr/bin/true", bin.join("pacman"))?;
    let paru = bin.join("paru");
    std::fs::write(
        &paru,
        "#!/bin/bash\n[ \"$1\" = -Syu ] || exit 0\ntrap '/usr/bin/sleep 0.5; echo cleaned > \"$HOME/cleaned\"; exit 1' INT\necho building\n/usr/bin/sleep 15\n",
    )?;
    std::fs::set_permissions(paru, std::fs::Permissions::from_mode(0o755))?;
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        "[update]\nauto_answer = true\npost_commands = [\"echo > $HOME/post\"]\n",
    )?;
    let (_, status) = drive(
        &home,
        &["update", "--only", "aur"],
        &[("full auto on", ""), ("building", "\x03")],
    )?;
    assert_eq!(status.exit_code(), 130);
    assert!(home.join("cleaned").exists(), "hung up while cleaning up");
    assert!(!home.join("post").exists(), "the run went on");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

const SUDO: &str = "[ \"$1\" = -n ] && shift\n[ \"$1\" = -v ] && exit 0\nexec \"$@\"";

/// An answer typed at the view is the only one, even when its echo is late:
/// full auto must not add a `y` for whoever reads next (#27).
#[test]
fn full_auto_does_not_answer_after_you_did() -> anyhow::Result<()> {
    let home = sandbox("shell-full-auto-typed");
    stubs(
        &home,
        &[
            ("sudo", SUDO),
            (
                "pacman",
                r#"[ "$1" = -Syu ] || exit 0
stty -echo
printf ':: Proceed with installation? [Y/n] '
read -r one; read -r -t 2 two
echo "first=[$one] next=[$two]""#,
            ),
        ],
    )?;
    std::os::unix::fs::symlink("/usr/bin/stty", home.join("bin/stty"))?;
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(config.join("config.toml"), "[update]\nauto_answer = true\n")?;
    let (raw, _) = drive(
        &home,
        &["update", "--only", "pacman"],
        &[("Proceed with installation?", "n\r"), ("next=", "")],
    )?;
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("first=[n] next=[]"), "{text}");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// The view reads the keys itself, so ^C there is passed on: nothing starts
/// after it, and what runs beside it ends.
#[test]
fn ctrl_c_in_the_view_stops_the_whole_run() -> anyhow::Result<()> {
    for args in [&["update"][..], &["update", "--parallel"]] {
        let home = sandbox(&format!("view-int-{}", args.len()));
        stubs(
            &home,
            &[
                ("sudo", SUDO),
                (
                    "pacman",
                    "[ \"$1\" = -Syu ] || exit 0\nfor i in {1..20}; do [ -e \"$HOME/started\" ] && break; /usr/bin/sleep 0.05; done\nprintf ':: Proceed with installation? [Y/n] '\nread -r a",
                ),
                (
                    "pipx",
                    "[ \"$1\" = upgrade-all ] || exit 0\necho > \"$HOME/started\"; /usr/bin/sleep 2; echo > \"$HOME/updated\"",
                ),
            ],
        )?;
        let parallel = args.len() > 1;
        let args = [args, &["--only", "pacman,pipx"]].concat();
        let (raw, status) = drive(&home, &args, &[("Proceed with installation?", "\x03")])?;
        assert!(!status.success());
        assert_eq!(home.join("started").exists(), parallel, "{args:?}");
        std::thread::sleep(std::time::Duration::from_millis(2300));
        assert!(
            !home.join("updated").exists(),
            "{args:?} went on: {}",
            String::from_utf8_lossy(&raw)
        );
        std::fs::remove_dir_all(home)?;
    }
    Ok(())
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

/// Executable stubs in `home/bin`.
fn stubs(home: &Path, tools: &[(&str, &str)]) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin)?;
    for (name, body) in tools {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/bash\n{body}\n"))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

#[test]
fn update_targets_pick_sources_and_packages() -> anyhow::Result<()> {
    let home = sandbox("targets");
    let list = "[ \"$1\" = list ] && [ \"$2\" = --app ] && printf 'App\\torg.x.App\\t1\\tstable\\tuser\\n'";
    stubs(&home, &[("uv", ""), ("pipx", ""), ("flatpak", list)])?;
    let plan = |args: &[&str]| {
        let out = run_faked(&home, &[&["update", "--dry-run"], args].concat());
        let text = [out.stdout, out.stderr].concat();
        (
            out.status.success(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    };
    let (ok, text) = plan(&["uv:ruff,black", "pipx"]);
    assert!(ok && text.contains("uv tool upgrade ruff black"), "{text}");
    assert!(
        text.contains("pipx upgrade-all") && !text.contains("pacman"),
        "{text}"
    );
    for (target, why) in [
        ("pacman:linux", "partial upgrade"),
        ("uv:--all", "expected SOURCE:PACKAGE"),
        ("nope", "unknown source"),
        ("flatpak:org.none", "no installed Flatpak"),
    ] {
        let (ok, text) = plan(&[target]);
        assert!(!ok && text.contains(why), "{target}: {text}");
    }
    assert!(!plan(&["uv", "--only", "pipx"]).0, "two ways to say it");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn a_raw_update_is_the_commands_and_their_output() -> anyhow::Result<()> {
    let home = sandbox("raw");
    let body = "[ \"$1\" = -Syu ] || [ \"$1\" = tool ] || exit 0; echo \"ran $0\" | /usr/bin/sed 's#/.*/##'";
    stubs(
        &home,
        &[("pacman", body), ("sudo", "exec \"$@\""), ("uv", body)],
    )?;
    let (raw, status) = drive(
        &home,
        &["update", "pacman", "uv", "--raw"],
        &[("ran uv", "")],
    )?;
    let text = String::from_utf8_lossy(&raw);
    assert!(status.success(), "{text}");
    assert!(text.contains(":: sudo pacman -Syu"), "{text}");
    assert!(text.contains("ran pacman"), "{text}");
    assert!(!text.contains("done"), "a report was printed: {text}");
    // A failed pacman still holds back the AUR helper (#85), and the exit says so.
    stubs(
        &home,
        &[
            ("pacman", "[ \"$1\" = -Syu ] && exit 1; exit 0"),
            ("paru", body),
        ],
    )?;
    let (raw, status) = drive(
        &home,
        &["update", "pacman", "aur", "--raw"],
        &[("failed", "")],
    )?;
    assert!(!status.success());
    assert!(!String::from_utf8_lossy(&raw).contains("ran paru"));
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn a_background_update_never_touches_pacman() -> anyhow::Result<()> {
    let home = sandbox("background-update");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pipx");
    let pipx = format!(
        "case \"$*\" in\n\"list --skip-maintenance --json\") /usr/bin/cat {0}/list.json ;;\n\
         *--outdated) /usr/bin/cat {0}/old.json ;;\nupgrade-all) echo x >> $HOME/upgraded ;;\nesac",
        fixtures.display()
    );
    stubs(
        &home,
        &[
            ("pipx", &pipx),
            ("notify-send", "echo \"$2\" >> $HOME/note"),
        ],
    )?;
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        "[general]\nnotifications = \"always\"\n[scan]\narch_news = false\nmirror_check = false\n",
    )?;
    let calls = "echo \"$*\" >> $HOME/pacman-calls\n";
    let out = run_faked_color(&home, &["background"], true, calls);
    assert!(out.status.success(), "{out:?}");
    assert!(
        !home.join("upgraded").exists(),
        "it only checks unless asked"
    );
    let out = run_faked_color(&home, &["background", "--update"], true, calls);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_to_string(home.join("upgraded"))?, "x\n");
    let calls = std::fs::read_to_string(home.join("pacman-calls"))?;
    assert!(!calls.contains("-Sy"), "{calls}");
    let note = std::fs::read_to_string(home.join("note"))?;
    assert!(note.contains("Updated: pipx"), "{note}");
    // pacman's update is still waiting, and it says so.
    assert!(
        note.lines()
            .last()
            .is_some_and(|l| l.contains("Updates found")),
        "{note}"
    );
    // Left out by the filter, nothing runs.
    let out = run_faked(&home, &["background", "--update", "--disable", "pipx"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_to_string(home.join("upgraded"))?, "x\n");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn timer_on_shows_what_it_will_run_and_off_removes_it() -> anyhow::Result<()> {
    let home = sandbox("timer");
    stubs(
        &home,
        &[
            ("pipx", ""),
            ("systemctl", "echo \"$*\" >> $HOME/systemctl"),
        ],
    )?;
    let out = run_faked(
        &home,
        &["timer", "on", "--update", "--only", "pipx", "--every", "1d"],
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        text.contains("pipx upgrade-all") && text.contains("notifications"),
        "{text}"
    );
    let units = home.join("config/systemd/user");
    let service = std::fs::read_to_string(units.join("paclens.service"))?;
    assert!(
        service.contains("background --update --only pipx\n"),
        "{service}"
    );
    assert!(
        service.contains(&format!("PATH={}/bin", home.display())),
        "{service}"
    );
    // Without a filter it still keeps to what it showed, and to this config.
    let other = home.join("other 1.toml");
    std::fs::write(&other, "")?;
    let other = other.to_string_lossy().into_owned();
    let out = run_faked(&home, &["timer", "on", "--update", "--config", &other]);
    assert!(out.status.success(), "{out:?}");
    let service = std::fs::read_to_string(units.join("paclens.service"))?;
    let line = service.lines().find(|l| l.starts_with("ExecStart="));
    let line = line.unwrap_or_default();
    assert!(line.contains(" --update --only "), "{line}");
    assert!(line.contains("pipx") && !line.contains("pacman"), "{line}");
    assert!(line.ends_with(&format!(" --config \"{other}\"")), "{line}");
    // pacman alone has nothing that can run unattended.
    let out = run_faked(&home, &["timer", "on", "--update", "--only", "pacman"]);
    assert!(!out.status.success());
    let out = run_faked(&home, &["timer", "off"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!units.join("paclens.service").exists());
    let calls = std::fs::read_to_string(home.join("systemctl"))?;
    assert!(calls.contains("--user enable paclens.timer"), "{calls}");
    assert!(
        calls.contains("--user disable --now paclens.timer"),
        "{calls}"
    );
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn rebuild_runs_the_helper_on_installed_aur_packages_only() -> anyhow::Result<()> {
    let home = sandbox("rebuild");
    stubs(
        &home,
        &[
            ("pacman", "[ \"$1\" = -Qm ] && echo 'foo 1-1'"),
            ("paru", "echo \"paru got $*\""),
        ],
    )?;
    let (raw, status) = drive(&home, &["rebuild", "foo"], &[("paru got", "")])?;
    let text = String::from_utf8_lossy(&raw);
    assert!(status.success(), "{text}");
    assert!(text.contains(":: paru -S --rebuild foo"), "{text}");
    let (raw, status) = drive(&home, &["rebuild", "bash"], &[("not an installed AUR", "")])?;
    assert!(!status.success());
    assert!(!String::from_utf8_lossy(&raw).contains("paru got"));
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// Stubs for an install: pacman and cargo both have `demo`; each command that
/// changes something writes itself to `ran`.
fn install_stubs(home: &Path, pending: &str) -> anyhow::Result<()> {
    let pacman = format!(
        r#"case "$1" in
-Ss) [[ "${{3,,}}" = demo* ]] && printf 'extra/demo 1-1\n    A demo\nextra/demo-extras 1-1\n    More\n' ;;
-Qu) printf '{pending}'; [ -n '{pending}' ] ;;
-S*) printf ':: Proceed with installation? [Y/n] '; read -r a; echo "pacman $* [$a]" >> "$HOME/ran" ;;
-Q*) exit 0 ;;
esac"#
    );
    stubs(
        home,
        &[
            (
                "sudo",
                r#"[ "$1" = -n ] && shift
[ "$1" = -v ] && { [ ! -e "$HOME/denied" ]; exit; }
exec "$@""#,
            ),
            ("pacman", &pacman),
            (
                "cargo",
                r#"case "$1 $2" in
"search "*) echo 'demo = "2.0.0"    # Another demo' ;;
"install --list") ;;
install*) (: </dev/tty) 2>/dev/null && echo "cargo could use sudo" >> "$HOME/ran"
[ -t 1 ] || echo "cargo is blind" >> "$HOME/ran"
echo "cargo $*" >> "$HOME/ran" ;;
esac"#,
            ),
        ],
    )?;
    Ok(())
}

#[test]
fn search_lists_every_source_and_says_what_failed() -> anyhow::Result<()> {
    let home = sandbox("search");
    install_stubs(&home, "")?;
    // No curl here: PyPI cannot be asked.
    stubs(&home, &[("uv", "")])?;
    let out = run_isolated(&home, &["search", "demo"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    let first: Vec<&str> = text
        .lines()
        .map(|l| l.split(' ').next().unwrap_or(""))
        .collect();
    assert_eq!(first, ["demo", "demo", "demo-extras"], "{text}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("uv not searched"), "{err}");

    let out = run_isolated(
        &home,
        &["search", "demo", "--format", "json", "--limit", "1"],
    );
    let json = json_stdout(&out);
    assert_eq!(json["total"], 3);
    assert_eq!(json["results"][0]["source"], "pacman");
    assert_eq!(json["not_searched"][0]["source"], "uv");

    assert!(
        !run_isolated(&home, &["search", "nothing", "--only", "pacman"])
            .status
            .success()
    );
    assert!(
        !run_isolated(&home, &["search", "--", "--root=/"])
            .status
            .success()
    );
    std::fs::remove_dir_all(home)?;
    Ok(())
}

fn run_isolated(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .arg("--no-color")
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", home.join("bin"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_DATA_HOME", home.join("data"))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run paclens")
}

#[test]
fn install_asks_which_source_and_runs_its_tool() -> anyhow::Result<()> {
    let home = sandbox("install");
    install_stubs(&home, "")?;
    let ran = || std::fs::read_to_string(home.join("ran")).unwrap_or_default();

    // Two sources, enter is the first; pacman asks its own question.
    let (raw, status) = drive(
        &home,
        &["install", "demo"],
        &[
            ("install which?", "\r"),
            ("Proceed with installation?", "y\r"),
        ],
    )?;
    let text = String::from_utf8_lossy(&raw);
    assert!(status.success(), "{text}");
    assert_eq!(ran(), "pacman -S extra/demo [y]\n");
    assert!(text.contains("sudo pacman -S extra/demo"), "{text}");

    // cargo asks nothing, so paclens does, and no is the default.
    for (answer, after) in [("\r", ""), ("y\r", "cargo install demo\n")] {
        std::fs::remove_file(home.join("ran")).ok();
        let (_, status) = drive(
            &home,
            &["install", "cargo:demo"],
            &[("Run it? [y/N]", answer)],
        )?;
        assert!(status.success());
        assert_eq!(ran(), after);
    }

    // Whatever the order asked for, pacman is first, and cargo's build
    // scripts do not have the terminal sudo knows (the stub looks).
    std::fs::remove_file(home.join("ran")).ok();
    let both = ["install", "cargo:demo", "pacman:demo"];
    let (raw, status) = drive(
        &home,
        &both,
        &[
            ("Run it? [y/N]", "y\r"),
            ("Proceed with installation?", "y\r"),
        ],
    )?;
    assert!(status.success(), "{}", String::from_utf8_lossy(&raw));
    assert_eq!(ran(), "pacman -S extra/demo [y]\ncargo install demo\n");
    let out = run_isolated(
        &home,
        &[&both[..], &["--dry-run", "--format", "json"]].concat(),
    );
    let json = json_stdout(&out);
    assert_eq!(json["authenticate"][1], "-v", "{json}");
    assert_eq!(json["install"][1], "pacman:extra/demo", "{json}");
    // No password, no install.
    std::fs::remove_file(home.join("ran")).ok();
    std::fs::write(home.join("denied"), "")?;
    let (_, status) = drive(&home, &both, &[("Run it? [y/N]", "y\r")])?;
    assert!(!status.success());
    assert_eq!(ran(), "");

    // Nobody to ask: nothing runs. A preview says which are meant.
    std::fs::remove_file(home.join("ran")).ok();
    let out = run_isolated(&home, &["install", "pacman:demo"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs a terminal"));
    let out = run_isolated(&home, &["install", "demo", "--dry-run"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("pacman:extra/demo, cargo:demo"));
    // Nearly the name is not the name.
    let out = run_isolated(&home, &["install", "pacman:Demo", "--dry-run"]);
    assert!(!out.status.success(), "{out:?}");
    // With a source silent, a bare name is not settled.
    stubs(&home, &[("uv", ""), ("cargo", "")])?;
    let out = run_isolated(&home, &["install", "demo", "--dry-run"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && err.contains("not every source"),
        "{err}"
    );
    assert_eq!(ran(), "");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// They would run before pacman gets to ask anything.
#[test]
fn install_asks_before_your_own_hooks_run() -> anyhow::Result<()> {
    let home = sandbox("install-hooks");
    install_stubs(&home, "a 1-1 -> 2-1\\n")?;
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::write(
        config.join("config.toml"),
        "[update]\npre_commands = [\"echo hook >> $HOME/ran\"]\n",
    )?;
    let ran = || std::fs::read_to_string(home.join("ran")).unwrap_or_default();
    let args = ["install", "pacman:demo"];
    let (raw, _) = drive(&home, &args, &[("Run it? [y/N]", "\r")])?;
    assert_eq!(ran(), "", "{}", String::from_utf8_lossy(&raw));
    let steps = [
        ("Run it? [y/N]", "y\r"),
        ("Proceed with installation?", "y\r"),
    ];
    let (raw, _) = drive(&home, &args, &steps)?;
    let text = String::from_utf8_lossy(&raw);
    assert_eq!(ran(), "hook\npacman -Syu extra/demo [y]\n", "{text}");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// A package ahead of the rest of the system is a partial upgrade.
#[test]
fn named_pacman_install_does_not_probe_npm() -> anyhow::Result<()> {
    let home = sandbox("install-no-npm");
    install_stubs(&home, "")?;
    stubs(&home, &[("npm", r#"echo "$*" >> "$HOME/npm-called""#)])?;
    let out = run_isolated(&home, &["install", "pacman:demo", "--dry-run"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!home.join("npm-called").exists());
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn install_updates_the_system_first_while_updates_are_pending() -> anyhow::Result<()> {
    let home = sandbox("install-pending");
    install_stubs(&home, "a 1-1 -> 2-1\\n")?;
    let out = run_isolated(&home, &["install", "pacman:demo", "--dry-run"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(text.contains("1 update is pending"), "{text}");
    assert!(text.contains("$ sudo pacman -Syu extra/demo"), "{text}");
    let args = ["install", "pacman:demo", "--dry-run", "--format", "json"];
    let json = json_stdout(&run_isolated(&home, &args));
    assert_eq!(json["install"][0], "pacman:extra/demo");
    assert_eq!(json["pending_updates"], 1);
    let step = &json["steps"][0];
    assert_eq!(step["command"].as_array().map(Vec::len), Some(4));
    assert_eq!(
        (&step["root"], &step["tool_asks"]),
        (&true.into(), &true.into())
    );
    // cargo's own do not touch the system.
    let out = run_isolated(&home, &["install", "cargo:demo", "--dry-run"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(text, "$ cargo install demo\n");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// What search prints, install takes, and means the same by.
#[test]
fn every_id_search_prints_is_one_install_takes() -> anyhow::Result<()> {
    let home = sandbox("ids");
    install_stubs(&home, "")?;
    stubs(
        &home,
        &[(
            "flatpak",
            r#"case "$1 $2" in
"remotes --user") echo flathub ;;
"search --user") printf 'org.demo.Demo\tDemo\tA demo\t1.0\tflathub\n' ;;
esac"#,
        )],
    )?;
    let found = json_stdout(&run_isolated(
        &home,
        &["search", "demo", "--format", "json"],
    ));
    let ids: Vec<&str> = found["results"]
        .as_array()
        .expect("in the output")
        .iter()
        .map(|row| row["id"].as_str().expect("in the output"))
        .collect();
    assert_eq!(ids.len(), 4, "{found}");
    for id in &ids {
        let args = ["install", id, "--dry-run", "--format", "json"];
        let json = json_stdout(&run_isolated(&home, &args));
        assert_eq!(json["install"], serde_json::json!([id]), "{json}");
        assert_eq!(json["hand_over"], format!("paclens install {id}"));
    }
    let out = run_isolated(&home, &["install", "uv:demo", "--dry-run"]);
    assert_eq!(out.status.code(), Some(5));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("\"uv\" is no source on this machine"), "{err}");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// An agent gets the command, a person runs it and is told who asked.
#[test]
fn a_handed_over_install_says_who_asked_and_is_recorded() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = sandbox("hand-over");
    install_stubs(&home, "")?;
    let signed = [
        "--by",
        "claude\u{1b}[31m",
        "--reason",
        "it's for\nthe tests",
    ];
    let preview = ["install", "pacman:demo", "--dry-run", "--format", "json"];
    let json = json_stdout(&run_isolated(&home, &[&preview[..], &signed].concat()));
    let command = json["hand_over"].as_str().expect("in the output");
    assert_eq!(
        command,
        r"paclens install pacman:extra/demo '--by=claude [31m' '--reason=it'\''s for the tests'"
    );
    assert_eq!(json["blocked"], serde_json::Value::Null);

    // Just what a shell makes of it.
    let words = Command::new("sh")
        .args(["-c", &format!("printf '%s\\n' {command}")])
        .output()?;
    let words = String::from_utf8(words.stdout)?;
    let args: Vec<&str> = words.lines().skip(1).collect();
    let (raw, status) = drive(
        &home,
        &args,
        &[
            ("says it is claude [31m: it's for the tests", ""),
            ("Proceed with installation?", "y\r"),
        ],
    )?;
    assert!(status.success(), "{}", String::from_utf8_lossy(&raw));

    let log = walk(&home.join("data"))
        .into_iter()
        .find(|p| std::fs::read_to_string(p).is_ok_and(|t| t.contains("run: ")))
        .expect("in the output");
    assert_eq!(std::fs::metadata(&log)?.permissions().mode() & 0o777, 0o600);
    let text = std::fs::read_to_string(&log)?;
    let record = text
        .lines()
        .find_map(|l| l.split_once("run: "))
        .expect("in the output")
        .1;
    let record: serde_json::Value = serde_json::from_str(record)?;
    assert_eq!(record["by"], "claude [31m");
    assert_eq!(record["reason"], "it's for the tests");
    assert_eq!(record["ids"], serde_json::json!(["pacman:extra/demo"]));
    let step = &record["steps"][0];
    assert_eq!(step["command"], "sudo pacman -S extra/demo");
    assert_eq!(step["result"], "done");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn an_update_preview_names_every_command() -> anyhow::Result<()> {
    let home = sandbox("update-preview");
    install_stubs(&home, "")?;
    stubs(&home, &[("paru", ""), ("pipx", "")])?;
    let args = ["update", "--dry-run", "--parallel", "--format", "json"];
    let json = json_stdout(&run_isolated(&home, &args));
    assert_eq!(json["command"], "update");
    assert_eq!(json["hand_over"], "paclens update --parallel");
    assert_eq!(json["update"], serde_json::json!(["pacman", "aur", "pipx"]));
    assert_eq!(json["authenticate"], serde_json::json!(["sudo", "-v"]));
    assert_eq!(json["keep_unlocked"][1], "-n");
    let step = |i: usize| {
        let s = &json["steps"][i];
        ["root", "calls_sudo", "tool_asks", "beside"]
            .map(|key| s[key].as_bool().expect("in the output"))
    };
    assert_eq!(step(0), [true, false, true, false], "{json}");
    assert_eq!(step(1), [false, true, true, false], "{json}");
    assert_eq!(step(2), [false, false, false, true], "{json}");
    assert_eq!(json["steps"][0]["command"][2], "-Syu");
    assert!(
        json["afterwards"]
            .as_str()
            .expect("in the output")
            .contains("asks")
    );

    let text = run_isolated(&home, &["update", "--dry-run"]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("sudo -v first\n"), "{text}");
    assert!(text.contains("sudo pacman -Syu  asks\n"), "{text}");

    let out = run_isolated(&home, &["update", "--format", "json"]);
    assert_eq!(out.status.code(), Some(2), "a run has no JSON of its own");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// One pacman update pending, unattended updates on, and a sudo that lets
/// `pacman -Syu` in by a rule for just that command.
fn unattended_stubs(tag: &str, asks: &str) -> anyhow::Result<PathBuf> {
    let home = sandbox(tag);
    let pacman = format!(
        r#"case "$1" in
-Syu) echo "syu $LC_ALL" >> "$HOME/ran"; {asks} ;;
-Qu) echo 'a 1-1 -> 2-1' ;;
-Q*) exit 0 ;;
esac"#
    );
    stubs(
        &home,
        &[
            ("pacman", &pacman),
            ("checkupdates", "echo 'a 1-1 -> 2-1'"),
            // Never this machine's own lock and log.
            (
                "pacman-conf",
                r#"case "$1" in
DBPath) echo "$HOME/db/" ;;
LogFile) echo "$HOME/pacman.log" ;;
esac"#,
            ),
            (
                "sudo",
                r#"echo "$*" >> "$HOME/sudo"
case "$*" in
"-n -v") exit 0 ;; # a remembered login: proves nothing
"-n -l -l -- "*) [ -e "$HOME/norule" ] && { echo "sudo: a password is required" >&2; exit 1; }
  printf 'Sudoers entry: x\n    Options: !authenticate\n    Commands:\n\t/usr/bin/pacman -Syu\n' ;;
"-A "*) word=$("$SUDO_ASKPASS" prompt)
  [ "$word" = right ] || { word=$("$SUDO_ASKPASS" again); [ "$word" = right ] || { echo "sudo: no password was provided" >&2; exit 1; }; }
  shift; [ "$1" = -v -o "$1" = -l ] && exit 0; exec "$@" ;;
"-n "*) shift; [ -e "$HOME/late" ] && { echo "sudo: a password is required" >&2; exit 1; }; exec "$@" ;;
*) echo "would prompt" >> "$HOME/ran"; exit 1 ;;
esac"#,
            ),
        ],
    )?;
    let config = home.join("config/paclens");
    std::fs::create_dir_all(&config)?;
    std::fs::create_dir_all(home.join("db"))?;
    std::fs::write(config.join("config.toml"), "[update]\nunattended = true\n")?;
    std::fs::write(home.join("pacman.log"), "")?;
    Ok(home)
}

const ROUTINE: &str =
    r#"printf ':: Proceed with installation? [Y/n] '; read -r a; echo "proceed=$a"; [ "$a" = y ]"#;
const UNATTENDED: [&str; 4] = ["update", "--unattended", "--format", "json"];

fn file(home: &Path, name: &str) -> String {
    std::fs::read_to_string(home.join(name)).unwrap_or_default()
}

#[test]
fn the_skill_comes_with_the_program() {
    let home = sandbox("skill");
    let out = run_isolated(&home, &["skill"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("---\nname: paclens\n"), "{text}");
    assert!(text.lines().count() < 60);
    let _ = std::fs::remove_dir_all(home);
}

/// The JSON and the exit code of a run that may end in either.
fn answer(out: &std::process::Output) -> (serde_json::Value, Option<i32>) {
    let json = serde_json::from_slice(&out.stdout);
    (
        json.unwrap_or_else(|e| panic!("{e}: {out:?}")),
        out.status.code(),
    )
}

#[test]
fn unattended_answers_the_routine_question_and_reports() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-ok", ROUTINE)?;
    stubs(
        &home,
        &[(
            "paru",
            r#"[ "$1" = -Qua ] && echo 'b 1-1 -> 2-1'; [ "$1" = -Syu ] && echo paru >> "$HOME/ran"; exit 0"#,
        )],
    )?;
    let preview = run_isolated(&home, &["update", "--unattended", "--dry-run"]);
    let shown = String::from_utf8_lossy(&preview.stdout);
    assert!(shown.starts_with("$ sudo -n pacman -Syu\n"), "{shown}");
    assert!(shown.ends_with("restart --auto\n") && !shown.contains("paru"));
    let (json, code) = answer(&run_isolated(
        &home,
        &[&UNATTENDED[..], &["--by", "clock"]].concat(),
    ));
    assert_eq!((code, &json["result"]), (Some(0), &"done".into()), "{json}");
    assert_eq!(json["answered"], serde_json::json!(["pacman"]));
    assert_eq!(
        file(&home, "ran"),
        "syu C.UTF-8\n",
        "once, and no AUR helper"
    );
    assert!(!file(&home, "sudo").contains("noconfirm"));
    let logs: String = walk(&home.join("data"))
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect();
    assert!(
        logs.contains(r#""by":"clock""#) && logs.contains(r#""unattended":true"#),
        "{logs}"
    );

    // The AUR alone is refused, and so is a machine that never said yes.
    let (json, code) = answer(&run_isolated(&home, &[&UNATTENDED[..], &["aur"]].concat()));
    assert_eq!(
        (code, &json["error"]["kind"]),
        (Some(3), &"needs_person".into())
    );
    std::fs::remove_file(home.join("config/paclens/config.toml"))?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(3));
    let why = json["error"]["message"].as_str().unwrap_or_default();
    assert!(why.contains("unattended = true"), "{why}");
    assert_eq!(file(&home, "ran"), "syu C.UTF-8\n", "nothing ran again");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_ends_at_any_other_question() -> anyhow::Result<()> {
    let ask = r#"printf ':: Replace a with \033[1mextra/b\033[0m? [Y/n] '; read -r a; echo "got=$a" >> "$HOME/ran""#;
    let home = unattended_stubs("alone-question", ask)?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(
        (code, &json["result"]),
        (Some(3), &"needs_person".into()),
        "{json}"
    );
    let need = &json["needs_person"][0];
    assert_eq!(need["kind"], "question");
    assert_eq!(
        need["what"],
        "pacman asked: :: Replace a with extra/b? [Y/n]"
    );
    assert_eq!(need["command"], "paclens update pacman");
    assert_eq!(json["answered"], serde_json::json!([]));
    assert!(!file(&home, "ran").contains("got="), "nothing was answered");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_without_a_way_to_root_changes_nothing() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-refused", ROUTINE)?;
    std::fs::write(
        home.join("config/paclens/config.toml"),
        "[update]\nunattended = true\npre_commands = [\"echo hook >> $HOME/ran\"]\n",
    )?;
    std::fs::write(home.join("norule"), "")?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(3), "{json}");
    let why = json["error"]["message"].as_str().unwrap_or_default();
    // No line to paste where there is no pacman: CI is not Arch.
    let here = Path::new("/usr/bin/pacman").exists();
    let rule = why.contains("NOPASSWD: /usr/bin/pacman -Syu");
    assert_eq!(rule, here, "{why}");
    assert_eq!(file(&home, "ran"), "", "not even the hook");

    // Let in at first, refused at the step: still nothing to answer.
    std::fs::remove_file(home.join("norule"))?;
    std::fs::write(home.join("late"), "")?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(
        (code, &json["needs_person"][0]["kind"]),
        (Some(3), &"password".into()),
        "{json}"
    );
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_askpass_is_asked_once_and_never_seen() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-askpass", ROUTINE)?;
    std::fs::write(home.join("norule"), "")?;
    stubs(
        &home,
        &[(
            "ask",
            r#"echo asked >> "$HOME/asked"; /bin/cat "$HOME/word""#,
        )],
    )?;
    let run = |word: &str| -> anyhow::Result<_> {
        std::fs::write(home.join("word"), word)?;
        let _ = std::fs::remove_file(home.join("asked"));
        let mut cmd = isolated(&home);
        cmd.args(UNATTENDED)
            .env("SUDO_ASKPASS", home.join("bin/ask"));
        Ok(answer(&cmd.stdin(std::process::Stdio::null()).output()?))
    };
    let (json, code) = run("wrong-secret")?;
    assert_eq!(code, Some(3), "{json}");
    assert_eq!(
        file(&home, "asked"),
        "asked\n",
        "a wrong password is not tried again"
    );
    assert_eq!(file(&home, "ran"), "");
    let (json, code) = run("right")?;
    assert_eq!(code, Some(0), "{json}");
    assert_eq!(file(&home, "ran"), "syu C.UTF-8\n");
    for path in walk(&home).iter().filter(|p| !p.ends_with("word")) {
        let text = std::fs::read(path).unwrap_or_default();
        assert!(!String::from_utf8_lossy(&text).contains("wrong-secret"));
        assert!(
            !path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("askpass-")),
            "{path:?}"
        );
    }
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_stops_a_silent_tool_and_never_hangs() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-silent", "exec /bin/sleep 300")?;
    std::fs::write(
        home.join("config/paclens/config.toml"),
        "[update]\nunattended = true\nunattended_silence_secs = 1\n",
    )?;
    // No input and no terminal: pipx sees neither, nor the way to a password.
    stubs(
        &home,
        &[(
            "pipx",
            r#"[ -z "$SUDO_ASKPASS" ] || echo leaked >> "$HOME/ran"
[ "$1" = upgrade-all ] || exit 0
[ -t 1 ] || (: </dev/tty) 2>/dev/null || echo "blind [$SUDO_ASKPASS]" >> "$HOME/ran"
printf 'Really? [y/N] '; read -r a || exit 1"#,
        )],
    )?;
    let start = std::time::Instant::now();
    let mut cmd = isolated(&home);
    cmd.args(UNATTENDED).env("SUDO_ASKPASS", "/nowhere");
    let (json, code) = answer(&cmd.stdin(std::process::Stdio::null()).output()?);
    assert!(start.elapsed() < std::time::Duration::from_secs(30));
    assert_eq!(
        json["steps"][0]["detail"], "stopped: it was silent for too long",
        "{json}"
    );
    assert_eq!(json["steps"][0]["result"], "stopped");
    assert_eq!(json["needs_person"][0]["kind"], "stopped", "{json}");
    assert_eq!(
        json["needs_person"][1]["what"], "pipx asked: Really? [y/N]",
        "{json}"
    );
    assert_eq!(code, Some(3));
    assert!(
        file(&home, "ran").contains("blind []\n") && !file(&home, "ran").contains("leaked"),
        "{}",
        file(&home, "ran")
    );
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// pacman writes from "transaction started" until it exits.
const WRITES: &str = r#"say() { echo "[2026-12-31T10:00:0$1+0000] [ALPM] $2" >> "$HOME/pacman.log"; }
printf ':: Proceed with installation? [Y/n] '; read -r a; echo
say 0 "transaction started"; echo started >> "$HOME/ran"; /usr/bin/sleep 2.5
say 1 "upgraded a (1-1 -> 2-1)"; say 2 "transaction completed"; /usr/bin/sleep 2.5
echo "hooks done" >> "$HOME/ran""#;

fn config(home: &Path, lines: &str) -> std::io::Result<()> {
    let text = format!("[update]\nunattended = true\n{lines}\n");
    std::fs::write(home.join("config/paclens/config.toml"), text)
}

#[test]
fn unattended_silence_never_cuts_pacman_off() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-writing", WRITES)?;
    config(&home, "unattended_silence_secs = 1")?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(0), "{json}");
    assert_eq!(file(&home, "ran"), "syu C.UTF-8\nstarted\nhooks done\n");
    assert_eq!(json["changed"][0]["to"], "2-1", "{json}");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_stopped_from_outside_lets_pacman_end_and_starts_nothing() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-stop", WRITES)?;
    config(&home, "post_commands = [\"echo post >> $HOME/ran\"]")?;
    let child = isolated(&home)
        .args(UNATTENDED)
        .stdin(std::process::Stdio::null())
        .spawn()?;
    let start = std::time::Instant::now();
    while !file(&home, "ran").contains("started") {
        assert!(start.elapsed() < std::time::Duration::from_secs(30));
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Command::new("kill").arg(child.id().to_string()).status()?;
    let (json, code) = answer(&child.wait_with_output()?);
    assert_eq!(file(&home, "ran"), "syu C.UTF-8\nstarted\nhooks done\n");
    assert_eq!(code, Some(3), "{json}");
    let steps = json["steps"].as_array().expect("in the output");
    let results: Vec<_> = steps.iter().map(|s| s["result"].as_str()).collect();
    assert_eq!(results, ["done", "stopped", "stopped"].map(Some), "{json}");
    assert_eq!(json["needs_person"][0]["kind"], "stopped");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn a_stopped_step_is_no_ignored_failure() -> anyhow::Result<()> {
    // A hook never fails the update, and pipx is told to be ignored.
    let home = unattended_stubs("alone-ignored", ROUTINE)?;
    let silent = r#"[ "$1" = upgrade-all ] && exec /bin/sleep 300; exit 0"#;
    stubs(&home, &[("pipx", silent)])?;
    config(
        &home,
        "unattended_silence_secs = 1\nignore_failures = [\"pipx\"]\npost_commands = [\"exec /bin/sleep 300\"]",
    )?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(3), "{json}");
    let kinds = [0, 1].map(|i| &json["needs_person"][i]["kind"]);
    assert_eq!(kinds, ["stopped", "stopped"], "{json}");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_ends_a_question_that_follows_its_yes() -> anyhow::Result<()> {
    let ask = format!("{ROUTINE}; printf ':: Import PGP key X? [Y/n] '; read -r a");
    let home = unattended_stubs("alone-key", &ask)?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(3), "{json}");
    let what = &json["needs_person"][0]["what"];
    assert_eq!(what, "pacman asked: :: Import PGP key X? [Y/n]");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_checks_the_root_your_hooks_want() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-hooks", ROUTINE)?;
    let pre = |hook: &str| config(&home, &format!("pre_commands = [\"{hook}\"]"));
    pre("cd / && sudo touch x")?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(3), "{json}");
    let why = json["error"]["message"].as_str().unwrap_or_default();
    assert!(why.contains("pre-hook 1 may want a password"), "{why}");
    assert_eq!(file(&home, "ran"), "");

    // A plain one without a rule: yours to write, no line to paste.
    std::fs::write(home.join("norule"), "")?;
    pre("sudo touch x")?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(3), "{json}");
    let why = json["error"]["message"].as_str().unwrap_or_default();
    assert!(why.contains("a rule of its own") && !why.contains("NOPASSWD"));
    std::fs::remove_file(home.join("norule"))?;

    pre("sudo -n touch x")?;
    let preview = run_isolated(&home, &["update", "--unattended", "--dry-run"]);
    let shown = String::from_utf8_lossy(&preview.stdout);
    assert!(!shown.contains("cannot run"), "{shown}");
    assert!(file(&home, "sudo").contains("-n -l -l -- touch x\n"));
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_counts_only_what_its_own_steps_changed() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-foreign", ROUTINE)?;
    let line = "[2026-12-31T10:00:00+0000] [ALPM] upgraded b (1-1 -> 2-1)";
    // Someone else's pacman, and then ours is never started.
    config(
        &home,
        &format!("pre_commands = [\"echo '{line}' >> $HOME/pacman.log; false\"]"),
    )?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(1), "{json}");
    assert_eq!(json["changed"], serde_json::json!([]), "{json}");
    assert_eq!(file(&home, "ran"), "");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_leaves_flatpak_to_you_and_records_an_empty_run() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-flatpak", ROUTINE)?;
    let rows = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/flatpak/");
    stubs(
        &home,
        &[
            ("checkupdates", "exit 2"),
            (
                "flatpak",
                &format!(
                    r#"case "$1 $2" in
"list --app") /usr/bin/cat {rows}list_apps.txt ;;
"list --runtime") /usr/bin/cat {rows}list_runtimes.txt ;;
"remote-ls --updates") /usr/bin/cat {rows}remote_ls_updates.txt ;;
update*) echo flatpak >> "$HOME/ran" ;;
esac"#
                ),
            ),
        ],
    )?;
    let args = [&UNATTENDED[..], &["--by=clock"]].concat();
    let out = run_isolated(&home, &args);
    let (json, code) = answer(&out);
    assert_eq!(code, Some(0), "{json}");
    assert_eq!(json["steps"], serde_json::json!([]), "{json}");
    let need = &json["needs_person"][0];
    assert_eq!(
        (&need["kind"], &need["command"]),
        (&"flatpak".into(), &"paclens update flatpak".into()),
        "{json}"
    );
    assert_eq!(file(&home, "ran"), "");
    let logs: String = walk(&home.join("data"))
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect();
    assert!(logs.contains(r#""result":"nothing to update""#), "{logs}");

    let args = [&UNATTENDED[..], &["flatpak"]].concat();
    assert_eq!(answer(&run_isolated(&home, &args)).1, Some(3));
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_says_who_asked_first_and_how_sudo_is_asked() -> anyhow::Result<()> {
    let home = unattended_stubs("alone-who", ROUTINE)?;
    let who = ["update", "--unattended", "--by=clock", "--reason=nightly"];
    let out = run_isolated(&home, &who);
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next().unwrap_or_default();
    assert!(first.ends_with("says it is clock: nightly"), "{text}");

    std::fs::write(home.join("norule"), "")?;
    let args = [&UNATTENDED[..], &["--dry-run"]].concat();
    let json = json_stdout(&run_isolated(&home, &args));
    assert_eq!(json["sudo"], serde_json::Value::Null, "{json}");
    assert!(json["blocked"].is_string(), "{json}");
    let out = isolated(&home)
        .args(args)
        .env("SUDO_ASKPASS", "/nowhere")
        .output()?;
    let json = json_stdout(&out);
    assert_eq!(json["sudo"], "-A", "{json}");
    assert_eq!(json["steps"][0]["command"][1], "-A", "{json}");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn an_update_handed_over_keeps_full_auto() -> anyhow::Result<()> {
    let home = sandbox("hand-over-auto");
    install_stubs(&home, "")?;
    let args = ["update", "--dry-run", "--auto", "--format", "json"];
    let json = json_stdout(&run_isolated(&home, &args));
    assert_eq!(json["hand_over"], "paclens update --auto");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn a_search_without_results_is_an_answer_in_json() -> anyhow::Result<()> {
    let home = sandbox("search-empty");
    install_stubs(&home, "")?;
    let args = ["search", "nothing", "--only", "pacman", "--format", "json"];
    let (json, code) = answer(&run_isolated(&home, &args));
    assert_eq!((code, &json["total"]), (Some(0), &0.into()), "{json}");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

/// After the yes, with a log that says nothing: `line` goes quiet for longer
/// than an unanswered question may.
fn quiet_after_the_yes(tag: &str, line: &str) -> anyhow::Result<()> {
    let ask =
        format!("{ROUTINE}; printf '{line}'; read -r -t 12 a; echo; echo ended >> \"$HOME/ran\"");
    let home = unattended_stubs(tag, &ask)?;
    let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
    assert_eq!(code, Some(0), "{json}");
    assert_eq!(file(&home, "ran"), "syu C.UTF-8\nended\n");
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn unattended_waits_for_a_quiet_progress_line() -> anyhow::Result<()> {
    quiet_after_the_yes("alone-progress", "(3/9) installing foo:")
}

#[test]
fn unattended_waits_for_a_scriptlets_question() -> anyhow::Result<()> {
    quiet_after_the_yes("alone-scriptlet", "Continue?")
}

#[test]
fn unattended_claims_changes_only_from_its_own_transaction() -> anyhow::Result<()> {
    let log = r#"for l in "transaction started" "upgraded b (1-1 -> 2-1)"; do echo "[2026-12-31T10:00:00+0000] [ALPM] $l" >> "$HOME/pacman.log"; done; /usr/bin/sleep 0.5; echo; exit 1"#;
    // Another pacman holds the lock and writes; then ours writes and fails.
    for (asks, changes) in [(log.to_string(), 0), (format!("{ROUTINE}; {log}"), 1)] {
        let home = unattended_stubs(&format!("alone-claims-{changes}"), &asks)?;
        let (json, code) = answer(&run_isolated(&home, &UNATTENDED));
        assert_eq!(code, Some(1), "{json}");
        assert_eq!(json["changed"].as_array().map(Vec::len), Some(changes));
        std::fs::remove_dir_all(home)?;
    }
    Ok(())
}
