//! Package source providers (pacman, flatpak) and the command-execution seam.
//!
//! `CommandRunner` is the injectable seam used for testing; `Provider` is the
//! per-source trait. Providers never call sudo and never know about each other
//! (design §6).

pub mod aur;
pub mod brew;
pub mod cargo;
pub mod flatpak;
pub mod fwupd;
pub mod gobin;
pub mod mirror;
pub mod news;
pub mod npm;
pub mod pacman;
pub mod pipx;
mod pypi_index;
pub mod rustup;
pub mod search;
pub mod simple;
pub mod uv;

/// Captured result of running a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// The command-execution seam. In production this spawns the real binary
/// ([`SystemCommandRunner`]); in tests a mock returns fixture output.
///
/// An `Err` means the process could not be executed at all (e.g. binary not
/// found). A command that runs but exits non-zero is `Ok` with `exit_code` set
/// — providers decide whether that is a failure.
pub trait CommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput>;

    /// [`run`](Self::run), telling `seen` how many blank-line-ended records
    /// the command has printed so far. Reporting is optional: a runner that
    /// has the output all at once has no progress to report.
    fn run_counting(
        &self,
        program: &str,
        args: &[&str],
        _seen: &dyn Fn(usize),
    ) -> std::io::Result<CommandOutput> {
        self.run(program, args)
    }
}

/// Runs commands via [`std::process::Command`], killing anything that runs
/// past the timeout (config `scan.provider_timeout_secs`; design §2 — a hung
/// `flatpak remote-ls` on an unreachable remote must never hang paclens).
pub struct SystemCommandRunner {
    timeout: std::time::Duration,
}

impl SystemCommandRunner {
    /// `timeout_secs == 0` disables the timeout.
    pub fn new(timeout_secs: u64) -> Self {
        SystemCommandRunner {
            timeout: std::time::Duration::from_secs(timeout_secs),
        }
    }
}

impl Default for SystemCommandRunner {
    fn default() -> Self {
        SystemCommandRunner::new(10)
    }
}

impl CommandRunner for SystemCommandRunner {
    fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
        self.run_counting(program, args, &|_| {})
    }

    fn run_counting(
        &self,
        program: &str,
        args: &[&str],
        seen: &dyn Fn(usize),
    ) -> std::io::Result<CommandOutput> {
        use std::io::{BufRead, BufReader, Read};
        use std::process::Stdio;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut command = std::process::Command::new(program);
        // Read by its English words, which pacman translates.
        if program == pacman::PACMAN_BIN && matches!(args.first(), Some(&"-Qo" | &"-Si" | &"-Qi")) {
            command.env("LC_ALL", "C");
        }
        let mut child = command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        // Drain the pipes on threads so a chatty child can't deadlock on a
        // full pipe while we wait.
        let records = std::sync::Arc::new(AtomicUsize::new(0));
        // Each reader holds a sender until EOF. The last one wakes the
        // caller immediately, even for commands shorter than a progress tick.
        let (tx, pipes) = std::sync::mpsc::channel::<()>();
        let drain = |reader: Option<Box<dyn Read + Send>>, done| {
            let records = records.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(r) = reader {
                    let mut r = BufReader::new(r);
                    while r.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                        if buf.ends_with(b"\n\n") {
                            records.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                drop(done);
                buf
            })
        };
        let stdout = drain(child.stdout.take().map(|s| Box::new(s) as _), tx.clone());
        let stderr = drain(child.stderr.take().map(|s| Box::new(s) as _), tx);

        let started = std::time::Instant::now();
        let mut reported = 0;
        let mut exited = None;
        let mut drained = false;
        let mut retry_ms = 1;
        let status = loop {
            let count = records.load(Ordering::Relaxed);
            if count > reported {
                reported = count;
                seen(count);
            }
            if exited.is_none() {
                exited = child.try_wait()?;
            }
            // A helper can exit while a descendant still holds its pipes.
            // Keep the timeout in force until joining both readers is safe.
            if drained && let Some(status) = exited {
                break status;
            }
            if !self.timeout.is_zero() && started.elapsed() > self.timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!(
                        "{program} exceeded the {}s provider timeout",
                        self.timeout.as_secs()
                    ),
                ));
            }
            if drained {
                // A process may close both streams before it exits.
                std::thread::sleep(std::time::Duration::from_millis(retry_ms));
                retry_ms = (retry_ms * 2).min(15);
            } else {
                drained = matches!(
                    pipes.recv_timeout(std::time::Duration::from_millis(15)),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
                );
            }
        };

        let stdout = stdout.join().unwrap_or_default();
        let stderr = stderr.join().unwrap_or_default();
        Ok(CommandOutput {
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            exit_code: status.code().unwrap_or(-1),
        })
    }
}

/// A provider-level failure. App code wraps these in `anyhow` with context.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("{reason}")]
    Incomplete {
        packages: Vec<crate::model::Package>,
        reason: String,
    },
    #[error("failed to execute `{program}`: {source}")]
    Exec {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("`{program}` exited with code {exit_code}: {stderr}")]
    CommandFailed {
        program: String,
        exit_code: i32,
        stderr: String,
    },
}

/// Preserve inventory if only the second (update) query failed.
fn with_updates(
    packages: Vec<crate::model::Package>,
    updates: Result<Vec<crate::model::PendingUpdate>, ProviderError>,
) -> Result<(Vec<crate::model::Package>, Vec<crate::model::PendingUpdate>), ProviderError> {
    match updates {
        Ok(updates) => Ok((packages, updates)),
        Err(err) => Err(ProviderError::Incomplete {
            packages,
            reason: err.to_string(),
        }),
    }
}

fn checked(
    runner: &dyn CommandRunner,
    bin: &str,
    args: &[&str],
    extra: i32,
) -> Result<CommandOutput, ProviderError> {
    let program = format!("{bin} {}", args.join(" "));
    let out = runner
        .run(bin, args)
        .map_err(|source| ProviderError::Exec {
            program: program.clone(),
            source,
        })?;
    if out.exit_code != 0 && out.exit_code != extra {
        return Err(ProviderError::CommandFailed {
            program,
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    Ok(out)
}

/// Is `name` an executable file on any `PATH` entry?
pub fn binary_on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| is_executable(&dir.join(name))))
        .unwrap_or(false)
}

/// A regular file executable by this caller.
///
/// The mode check is not pedantry: detection decides which AUR helper paclens
/// will hand a plan to, so a non-executable file named `paru` sitting on
/// `PATH` must not answer that question. `is_file()` alone would say yes.
pub(crate) fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: name remains a live NUL-terminated path for the call.
    path.is_file()
        && unsafe {
            libc::faccessat(libc::AT_FDCWD, name.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0
        }
}

/// Test-only helpers shared by the provider submodule tests.
#[cfg(test)]
pub(crate) mod test_support {
    use super::{CommandOutput, CommandRunner};
    use std::collections::HashMap;

    /// Fixture-backed runner keyed by `"program arg1 arg2"` (design §12).
    pub(crate) struct MockRunner {
        responses: HashMap<String, CommandOutput>,
    }

    impl MockRunner {
        pub(crate) fn new() -> Self {
            Self {
                responses: HashMap::new(),
            }
        }

        /// Register stdout + exit code for a `"program args..."` invocation.
        pub(crate) fn with(mut self, key: &str, stdout: &str, exit_code: i32) -> Self {
            self.responses.insert(
                key.to_string(),
                CommandOutput {
                    stdout: stdout.to_string(),
                    stderr: String::new(),
                    exit_code,
                },
            );
            self
        }

        /// Nothing on stdout, a reason on stderr.
        pub(crate) fn fails(mut self, key: &str, stderr: &str, exit_code: i32) -> Self {
            self = self.with(key, "", exit_code);
            if let Some(out) = self.responses.get_mut(key) {
                out.stderr = stderr.to_string();
            }
            self
        }
    }

    impl CommandRunner for MockRunner {
        fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
            let key = format!("{} {}", program, args.join(" "));
            if self
                .responses
                .get(&key)
                .is_some_and(|o| o.exit_code == i32::MIN)
            {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            self.responses.get(&key).cloned().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, format!("no mock for: {key}"))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_on_path_finds_sh() {
        assert!(binary_on_path("sh"));
    }

    #[test]
    fn system_runner_captures_output_and_exit_code() {
        let runner = SystemCommandRunner::default();
        let out = runner
            .run("sh", &["-c", "echo hi; echo err >&2; exit 3"])
            .expect("runs");
        assert_eq!(out.stdout.trim(), "hi");
        assert_eq!(out.stderr.trim(), "err");
        assert_eq!(out.exit_code, 3);
    }

    #[test]
    fn records_are_counted_while_the_command_still_runs() {
        let seen = std::sync::Mutex::new(Vec::new());
        let out = SystemCommandRunner::default()
            .run_counting(
                "sh",
                &[
                    "-c",
                    "printf 'a\\nb\\n\\nc\\n\\n'; sleep 0.3; printf 'd\\n\\n'",
                ],
                &|n| seen.lock().expect("lock").push(n),
            )
            .expect("runs");
        assert_eq!(out.stdout, "a\nb\n\nc\n\nd\n\n", "nothing is lost");
        let seen = seen.into_inner().expect("lock");
        assert!(seen.contains(&2), "two were in before it ended: {seen:?}");
        assert!(seen.is_sorted(), "{seen:?}");
    }

    #[test]
    fn system_runner_kills_a_hung_command_at_the_timeout() {
        let runner = SystemCommandRunner::new(1);
        let started = std::time::Instant::now();
        let err = runner.run("sleep", &["30"]).expect_err("must time out");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "did not kill promptly"
        );
    }

    #[test]
    fn provider_timeout_covers_pipes_inherited_after_exit() {
        let runner = SystemCommandRunner {
            timeout: std::time::Duration::from_millis(100),
        };
        let err = runner
            .run("sh", &["-c", "sleep 0.4 &"])
            .expect_err("pipe still open");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn zero_timeout_means_no_timeout() {
        let runner = SystemCommandRunner::new(0);
        let out = runner
            .run("sh", &["-c", "sleep 0.1; echo done"])
            .expect("runs");
        assert_eq!(out.stdout.trim(), "done");
    }

    #[test]
    fn binary_on_path_rejects_nonsense() {
        assert!(!binary_on_path("paclens-definitely-not-a-real-binary"));
    }

    #[test]
    fn a_non_executable_file_is_not_a_binary() {
        // Detection decides which AUR helper gets handed a plan, so a plain
        // file named like one must not answer that question.
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("paclens-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("paru");
        std::fs::File::create(&path)
            .and_then(|mut f| f.write_all(b"not a program"))
            .expect("write");

        assert!(!is_executable(&path), "mode 0644 must not count");

        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(is_executable(&path), "mode 0755 must count");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_is_not_a_binary() {
        // Directories carry execute bits meaning "traversable"; `/usr/bin/sh`
        // being a dir would not make `sh` runnable.
        assert!(!is_executable(std::path::Path::new("/usr/bin")));
    }

    #[test]
    fn system_runner_captures_stdout_and_zero_exit() {
        let out = SystemCommandRunner::default()
            .run("echo", &["hello"])
            .unwrap();
        assert_eq!(out.stdout.trim(), "hello");
        assert_eq!(out.exit_code, 0);
    }

    #[test]
    fn system_runner_reports_nonzero_exit() {
        let out = SystemCommandRunner::default().run("false", &[]).unwrap();
        assert_ne!(out.exit_code, 0);
    }

    #[test]
    fn system_runner_errors_when_binary_missing() {
        let result =
            SystemCommandRunner::default().run("paclens-definitely-not-a-real-binary", &[]);
        assert!(result.is_err());
    }

    #[test]
    fn provider_error_display_includes_context() {
        let failed = ProviderError::CommandFailed {
            program: "pacman -Qi".to_string(),
            exit_code: 1,
            stderr: "db locked".to_string(),
        };
        let text = failed.to_string();
        assert!(text.contains("pacman -Qi"));
        assert!(text.contains("db locked"));
    }
}
