//! `paclens transcript`: the last recorded pacman run, as pacman printed it.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::analyzer::prompt;
use crate::analyzer::sessions::{self, Session};
use crate::cli::history::{TAIL_BYTES, pacman_log_path, read_tail};
use crate::executor::UpdateLog;
use crate::model::ScanResult;
use crate::update_view::live::TRANSCRIPT;
use crate::update_view::replay;
use crate::update_view::screen::Settler;

/// Copy the last run's transcript to `out`, minus the `Script started …`
/// header line. A terminal gets the raw bytes and renders pacman's colours;
/// a file or a pipe gets the lines as they ended up on the screen.
pub fn run(dir: &Path, terminal: bool, out: &mut impl Write) -> Result<()> {
    let path = dir.join(TRANSCRIPT);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("no pacman run recorded yet")
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    if terminal {
        out.write_all(body(&bytes))?;
    } else {
        for line in settled(&bytes) {
            writeln!(out, "{line}")?;
        }
    }
    out.flush()?;
    Ok(())
}

/// The last run as a prompt for an AI chat; `None` when nothing in it failed
/// (#84). The dashboard shows this same text.
pub fn prompt(scan: Option<&ScanResult>) -> Result<Option<String>> {
    let Some(path) = UpdateLog::latest_path() else {
        bail!("no update log yet — nothing has been executed");
    };
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    // A run refused before its first step has nothing to show.
    let mut sessions = sessions::parse(&text).into_iter().rev();
    let Some(session) = sessions.find(|s| !s.steps.is_empty()) else {
        return Ok(None);
    };
    let dir = crate::scanner::cache::cache_dir();
    let transcript = dir
        .ok()
        .and_then(|d| std::fs::read(d.join(TRANSCRIPT)).ok());
    Ok(prompt::build(&prompt::Facts {
        output: transcript.and_then(|t| lines_of(&t, &session)),
        session: &session,
        pacman_log: read_tail(pacman_log_path(), TAIL_BYTES).ok(),
        scan,
        kernel: std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map_or("unknown".into(), |k| k.trim().to_string()),
        now: chrono::Local::now().fixed_offset(),
    }))
}

/// The transcript as settled lines, if it was made during `session`: the one
/// on disk may be from another run.
fn lines_of(transcript: &[u8], session: &Session) -> Option<Vec<String>> {
    let start = replay::script_start(transcript)?;
    if start < session.started || session.ended.is_some_and(|end| start > end) {
        return None;
    }
    Some(settled(transcript))
}

/// What was left on the screen, line by line, without colours or redraws.
fn settled(transcript: &[u8]) -> Vec<String> {
    let cols = replay::header_field(transcript, "COLUMNS").and_then(|c| c.parse().ok());
    let mut settler = Settler::new(cols.unwrap_or(200));
    let mut lines = settler.feed(body(transcript));
    lines.push(settler.partial());
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// Everything after the `Script started …` header line.
fn body(transcript: &[u8]) -> &[u8] {
    transcript
        .iter()
        .position(|&b| b == b'\n')
        .map_or(&[], |i| &transcript[i + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("paclens-transcript-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn writes_the_bytes_after_the_header_line() {
        let dir = temp_dir("body");
        fs::write(
            dir.join(TRANSCRIPT),
            b"Script started on 2026-10-19 [COMMAND=\"pacman -Syu\"]\n\x1b[1m:: Synchronizing\x1b[0m\r\nend",
        )
        .unwrap();
        let mut out = Vec::new();
        run(&dir, true, &mut out).unwrap();
        assert_eq!(out, b"\x1b[1m:: Synchronizing\x1b[0m\r\nend");
        out.clear();
        run(&dir, false, &mut out).unwrap();
        assert_eq!(out, b":: Synchronizing\nend\n");
        let _ = fs::remove_dir_all(&dir);
    }

    /// pacman's real words for the failure in #84, from a throwaway root.
    #[test]
    fn a_real_dependency_failure_as_a_prompt() {
        use crate::model::{InstallReason, Package, SourceId};
        let transcript = include_bytes!("../../tests/fixtures/pacman-failed-dependency.out");
        let session = |hour: u32| {
            sessions::parse(&format!(
                "[2026-12-24T{hour}:35:50Z INFO] update session started\n\
                 [2026-12-24T{hour}:35:50Z INFO] pacman: running sudo pacman -Syu\n\
                 [2026-12-24T{hour}:35:54Z INFO] pacman: failed, exit 1\n\
                 [2026-12-24T{hour}:35:54Z INFO] aur: skipped — pacman did not finish\n\
                 [2026-12-24T{hour}:35:54Z INFO] update session complete: x\n"
            ))
            .remove(0)
        };
        assert_eq!(lines_of(transcript, &session(11)), None, "a later run's");
        assert_eq!(lines_of(transcript, &session(13)), None, "an earlier run's");
        let pkg = |name: &str, provides: &str, source_id: SourceId, by: &[&str]| Package {
            name: name.into(),
            version: "1.0-1".into(),
            install_reason: InstallReason::Dependency,
            size_bytes: None,
            description: None,
            depends_on: vec![],
            required_by: by.iter().map(|b| b.to_string()).collect(),
            optional_deps: vec![],
            provides: vec![provides.into()],
            runtime: false,
            scope: None,
            foreign: source_id == SourceId::aur(),
            signed: false,
            packager: None,
            installation: None,
            flatpak_ref: None,
            repo_version: (name == "libjxl").then(|| ("extra".into(), "0.13.0-1".into())),
            source_id,
        };
        let mut scan = ScanResult::empty();
        scan.scanned_at = chrono::DateTime::from_timestamp(1_766_000_000, 0).unwrap();
        scan.packages = vec![
            pkg(
                "libjxl",
                "libjxl.so=0.11-64",
                SourceId::pacman(),
                &["python-dlib"],
            ),
            pkg("python-dlib", "", SourceId::aur(), &[]),
            pkg("transaction", "", SourceId::cargo(), &[]),
            pkg("extra-cmake-modules", "", SourceId::pacman(), &[]),
        ];
        let session = session(12);
        let text = prompt::build(&prompt::Facts {
            output: lines_of(transcript, &session),
            session: &session,
            pacman_log: Some(
                include_str!("../../tests/fixtures/pacman-failed-dependency.log").into(),
            ),
            scan: Some(&scan),
            kernel: "7.3.9-zen".into(),
            now: chrono::DateTime::parse_from_rfc3339("2026-12-24T18:06:00+05:30").unwrap(),
        })
        .unwrap();
        let (head, rest) = text.split_once("## What failed\n").unwrap();
        assert!(head.starts_with("Investigate and solve this Arch Linux update failure."));
        let expected = format!(
            r#"
- pacman: sudo pacman -Syu — exit 1
````text
:: Synchronizing package databases...
 extra
:: Starting full system upgrade...
resolving dependencies...
looking for conflicting packages...
error: failed to prepare transaction (could not satisfy dependencies)
:: installing libjxl (0.13.0-1) breaks dependency 'libjxl.so=0.11-64' required by python-dlib
````

## The whole run, started 2026-12-24 18:05 +05:30

- pacman: sudo pacman -Syu — exit 1
- aur: skipped — pacman did not finish

## pacman.log during the run

````text
[2026-12-24T18:05:53+0530] [PACMAN] Running 'pacman -Syu'
[2026-12-24T18:05:53+0530] [PACMAN] synchronizing package lists
[2026-12-24T18:05:53+0530] [PACMAN] starting full system upgrade
````
pacman began to refresh its package databases and completed no transaction after that. They may be newer than what is installed, so installing a single package now could be a partial upgrade.

## Installed packages the error names, as the scan of 2025-12-17 19:33 UTC saw them

- libjxl 1.0-1 — installed as a dependency, from a repository, extra has 0.13.0-1, required by python-dlib
- python-dlib 1.0-1 — installed as a dependency, from the AUR or built here, required by nothing

## System

- paclens {}
- kernel 7.3.9-zen (running)
- AUR helper: none known
- written 2026-12-24 18:06 +05:30
"#,
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(rest, expected);
    }

    #[test]
    fn missing_transcript_says_no_run_recorded() {
        let dir = temp_dir("missing");
        let err = run(&dir, true, &mut Vec::new()).unwrap_err();
        assert_eq!(err.to_string(), "no pacman run recorded yet");
        let _ = fs::remove_dir_all(&dir);
    }
}
