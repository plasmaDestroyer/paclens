//! `lastsync` tells when a mirror copied the tree, `lastupdate` when the master last changed.

use serde::{Deserialize, Serialize};

use super::CommandRunner;

/// The master serves no `lastsync` over HTTPS.
pub const REFERENCE: &str = "https://rsync.archlinux.org/lastupdate";

/// A marker further past the local clock than this is not a time at all.
const FUTURE_SLACK: i64 = 86_400;

/// `None` is a read that gave no usable number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorCheck {
    pub server: String,
    pub mirror: Option<i64>,
    pub reference: Option<i64>,
}

pub fn check(runner: &dyn CommandRunner, timeout_secs: u64) -> Option<MirrorCheck> {
    let out = runner
        .run("pacman-conf", &["--repo=core", "Server"])
        .ok()
        .filter(|o| o.exit_code == 0)?;
    let server = out.stdout.lines().next()?.trim().to_string();
    if server.is_empty() {
        return None;
    }
    let now = chrono::Utc::now().timestamp();
    let read = |url: &str| fetch(runner, url, timeout_secs).and_then(|b| parse_stamp(&b, now));
    // The master first: without it there is nothing to compare, so no request
    // goes to the mirror.
    let reference = read(REFERENCE);
    let mirror = reference
        .and(base(&server))
        .and_then(|b| read(&format!("{b}lastsync")));
    Some(MirrorCheck {
        server: without_userinfo(&server),
        mirror,
        reference,
    })
}

/// Drops `user:password@`: the result lands in the scan cache.
fn without_userinfo(server: &str) -> String {
    let Some((scheme, rest)) = server.split_once("://") else {
        return server.to_string();
    };
    let end = rest.find('/').unwrap_or(rest.len());
    match rest[..end].rsplit_once('@') {
        Some((_, host)) => format!("{scheme}://{host}{}", &rest[end..]),
        None => server.to_string(),
    }
}

/// Everything before `core/os/<arch>`. Any other layout is not guessed at.
pub fn base(server: &str) -> Option<&str> {
    let (rest, arch) = server.trim_end_matches('/').rsplit_once('/')?;
    let rest = rest.strip_suffix("/core/os")?;
    if arch.is_empty() {
        return None;
    }
    Some(&server[..=rest.len()])
}

/// A timeout of 0 means none.
fn fetch(runner: &dyn CommandRunner, url: &str, timeout_secs: u64) -> Option<String> {
    let timeout = timeout_secs.to_string();
    let mut args = vec!["-fsSL", "--max-filesize", "64"];
    if timeout_secs > 0 {
        args.extend(["--max-time", &timeout]);
    }
    args.push(url);
    let out = runner
        .run("curl", &args)
        .ok()
        .filter(|o| o.exit_code == 0)?;
    Some(out.stdout)
}

/// One decimal Unix time and nothing else: an error page or an impossible
/// time must not read as a huge gap.
pub fn parse_stamp(body: &str, now: i64) -> Option<i64> {
    let s = body.trim();
    if s.is_empty() || s.len() > 12 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse()
        .ok()
        .filter(|&t| t >= 1_000_000_000 && t <= now + FUTURE_SLACK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::test_support::MockRunner;

    const SERVERS: &str = include_str!("../../tests/fixtures/pacman/pacman-conf-core-server.txt");
    const CURL: &str = "curl -fsSL --max-filesize 64 --max-time 10";
    const NOW: i64 = 1_793_903_513;

    #[test]
    fn a_stamp_is_one_decimal_unix_time() {
        assert_eq!(parse_stamp("1793900867\n", NOW), Some(1_793_900_867));
        assert_eq!(parse_stamp("  1793900867  ", NOW), Some(1_793_900_867));
        assert_eq!(
            parse_stamp(&(NOW + 3600).to_string(), NOW),
            Some(NOW + 3600)
        );
    }

    #[test]
    fn anything_else_is_no_stamp() {
        for bad in [
            "",
            "\n",
            "<html>404</html>",
            "1793900867 1793900000",
            "-1793900867",
            "17939008.67",
            "1",
            "0",
            "9999999999999",
            "999999999999",
        ] {
            assert_eq!(parse_stamp(bad, NOW), None, "{bad:?}");
        }
    }

    #[test]
    fn more_than_a_day_past_now_is_no_stamp() {
        assert_eq!(parse_stamp(&(NOW + 86_401).to_string(), NOW), None);
        assert_eq!(
            parse_stamp(&(NOW + 86_400).to_string(), NOW),
            Some(NOW + 86_400)
        );
    }

    #[test]
    fn base_strips_core_os_arch() {
        assert_eq!(
            base("https://archlinux.cachyos.org/repo/core/os/x86_64"),
            Some("https://archlinux.cachyos.org/repo/")
        );
        assert_eq!(
            base("https://geo.mirror.pkgbuild.com/core/os/x86_64/"),
            Some("https://geo.mirror.pkgbuild.com/")
        );
        assert_eq!(
            base("file:///srv/mirror/core/os/x86_64"),
            Some("file:///srv/mirror/")
        );
    }

    #[test]
    fn any_other_layout_has_no_base() {
        for s in [
            "https://x.org/arch/",
            "https://x.org/core/os/",
            "https://x.org/extra/os/x86_64",
            "https://x.org/mycore/os/x86_64",
            "",
        ] {
            assert_eq!(base(s), None, "{s:?}");
        }
    }

    #[test]
    fn a_zero_timeout_passes_no_max_time() {
        let runner = MockRunner::new().with(
            &format!("curl -fsSL --max-filesize 64 {REFERENCE}"),
            "1793902445\n",
            0,
        );
        assert_eq!(
            fetch(&runner, REFERENCE, 0).as_deref(),
            Some("1793902445\n")
        );
    }

    #[test]
    fn both_markers_are_read_from_the_first_core_server() {
        let runner = MockRunner::new()
            .with("pacman-conf --repo=core Server", SERVERS, 0)
            .with(
                &format!("{CURL} https://archlinux.cachyos.org/repo/lastsync"),
                "1793900867\n",
                0,
            )
            .with(&format!("{CURL} {REFERENCE}"), "1793902445\n", 0);
        assert_eq!(
            check(&runner, 10),
            Some(MirrorCheck {
                server: "https://archlinux.cachyos.org/repo/core/os/x86_64".into(),
                mirror: Some(1_793_900_867),
                reference: Some(1_793_902_445),
            })
        );
    }

    #[test]
    fn a_master_stamp_from_the_future_is_no_master() {
        let ahead = chrono::Utc::now().timestamp() + 2 * 86_400;
        let runner = MockRunner::new()
            .with("pacman-conf --repo=core Server", SERVERS, 0)
            .with(&format!("{CURL} {REFERENCE}"), &ahead.to_string(), 0)
            .with(
                &format!("{CURL} https://archlinux.cachyos.org/repo/lastsync"),
                "1793900867\n",
                0,
            );
        let c = check(&runner, 10).unwrap();
        assert_eq!((c.reference, c.mirror), (None, None));
    }

    #[test]
    fn no_master_means_the_mirror_is_not_asked() {
        let runner = MockRunner::new()
            .with("pacman-conf --repo=core Server", SERVERS, 0)
            .with(
                &format!("{CURL} https://archlinux.cachyos.org/repo/lastsync"),
                "1793900867\n",
                0,
            );
        assert_eq!(check(&runner, 10).unwrap().mirror, None);
    }

    #[test]
    fn offline_is_a_check_with_no_numbers() {
        let runner = MockRunner::new().with("pacman-conf --repo=core Server", SERVERS, 0);
        let c = check(&runner, 10).unwrap();
        assert_eq!((c.mirror, c.reference), (None, None));
    }

    #[test]
    fn a_failed_http_read_is_no_number_even_with_a_body() {
        let runner = MockRunner::new()
            .with("pacman-conf --repo=core Server", SERVERS, 0)
            .with(&format!("{CURL} {REFERENCE}"), "1793902445\n", 0)
            .with(
                &format!("{CURL} https://archlinux.cachyos.org/repo/lastsync"),
                "1793900867\n",
                22,
            );
        let c = check(&runner, 10).unwrap();
        assert_eq!((c.reference, c.mirror), (Some(1_793_902_445), None));
    }

    #[test]
    fn credentials_are_used_but_never_kept() {
        let runner = MockRunner::new()
            .with(
                "pacman-conf --repo=core Server",
                "https://u:secret@m.example/arch/core/os/x86_64\n",
                0,
            )
            .with(&format!("{CURL} {REFERENCE}"), "1793902445\n", 0)
            .with(
                &format!("{CURL} https://u:secret@m.example/arch/lastsync"),
                "1793900867\n",
                0,
            );
        let c = check(&runner, 10).unwrap();
        assert_eq!(c.server, "https://m.example/arch/core/os/x86_64");
        assert_eq!(c.mirror, Some(1_793_900_867));
    }

    #[test]
    fn without_userinfo_leaves_other_urls_alone() {
        assert_eq!(
            without_userinfo("https://a@b.org/x@y/core"),
            "https://b.org/x@y/core"
        );
        assert_eq!(without_userinfo("https://b.org/core"), "https://b.org/core");
        assert_eq!(without_userinfo("file:///srv/m/core"), "file:///srv/m/core");
        assert_eq!(without_userinfo("weird"), "weird");
    }

    #[test]
    fn no_core_server_is_no_check() {
        assert_eq!(check(&MockRunner::new(), 10), None);
        let empty = MockRunner::new().with("pacman-conf --repo=core Server", "", 0);
        assert_eq!(check(&empty, 10), None);
        let failed = MockRunner::new().with("pacman-conf --repo=core Server", SERVERS, 1);
        assert_eq!(check(&failed, 10), None);
    }
}
