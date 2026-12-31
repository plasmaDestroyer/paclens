//! Compares the master's `lastupdate` with the mirror's `lastsync`: both on the master's clock.

use crate::providers::mirror::MirrorCheck;

/// Under a day is a mirror between syncs, not a stale one.
pub const DAY: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Verdict {
    /// The check did not run, the reference was unreachable, or the gap is under a day.
    Quiet,
    Unknown {
        host: String,
    },
    /// Rounded down, so never more than was measured.
    Behind {
        host: String,
        days: i64,
    },
}

/// Drops a `user:password@`, which must never be printed.
pub fn host(server: &str) -> &str {
    server
        .split_once("://")
        .and_then(|(_, r)| r.split('/').next())
        .map(|a| a.rsplit_once('@').map_or(a, |(_, h)| h))
        .filter(|h| !h.is_empty())
        .unwrap_or(server)
}

pub fn verdict(check: Option<&MirrorCheck>) -> Verdict {
    let Some(c) = check else {
        return Verdict::Quiet;
    };
    let Some(reference) = c.reference else {
        return Verdict::Quiet;
    };
    let host = host(&c.server).to_string();
    match c.mirror {
        None => Verdict::Unknown { host },
        Some(m) if reference - m >= DAY => Verdict::Behind {
            host,
            days: (reference - m) / DAY,
        },
        Some(_) => Verdict::Quiet,
    }
}

fn days(n: i64) -> String {
    format!("{n} day{}", if n == 1 { "" } else { "s" })
}

impl Verdict {
    pub fn note(&self) -> Option<String> {
        match self {
            Verdict::Quiet => None,
            Verdict::Unknown { host } => Some(format!("core mirror {host}: staleness unknown")),
            Verdict::Behind { host, days: n } => {
                Some(format!("core mirror {host} is {} behind Arch", days(*n)))
            }
        }
    }

    pub fn hint(&self) -> Option<&'static str> {
        matches!(self, Verdict::Behind { .. })
            .then_some("list fresh mirrors (writes nothing): reflector --latest 20 --sort rate")
    }

    /// `Unknown` gets none, or a mirror without the file would hold a row for ever.
    pub fn label(&self) -> Option<String> {
        match self {
            Verdict::Behind { days: n, .. } => Some(format!("{} behind", days(*n))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: &str = "https://archlinux.cachyos.org/repo/core/os/x86_64";
    const NOW: i64 = 1_793_902_445;

    fn check(mirror: Option<i64>, reference: Option<i64>) -> MirrorCheck {
        MirrorCheck {
            server: SERVER.into(),
            mirror,
            reference,
        }
    }

    #[test]
    fn host_is_the_authority() {
        assert_eq!(host(SERVER), "archlinux.cachyos.org");
        assert_eq!(
            host("file:///srv/m/core/os/x86_64"),
            "file:///srv/m/core/os/x86_64"
        );
        assert_eq!(host("weird"), "weird");
        assert_eq!(
            host("https://user:secret@example.org/core/os/x86_64"),
            "example.org"
        );
    }

    #[test]
    fn no_check_or_offline_is_quiet() {
        assert_eq!(verdict(None), Verdict::Quiet);
        assert_eq!(verdict(Some(&check(None, None))), Verdict::Quiet);
        assert_eq!(
            verdict(Some(&check(Some(NOW - 9 * DAY), None))),
            Verdict::Quiet
        );
    }

    #[test]
    fn reference_without_mirror_is_unknown() {
        let v = verdict(Some(&check(None, Some(NOW))));
        assert_eq!(
            v,
            Verdict::Unknown {
                host: "archlinux.cachyos.org".into()
            }
        );
        assert_eq!(
            v.note().unwrap(),
            "core mirror archlinux.cachyos.org: staleness unknown"
        );
        assert_eq!(v.label(), None);
        assert_eq!(v.hint(), None);
    }

    #[test]
    fn under_a_day_or_ahead_is_quiet() {
        for m in [NOW, NOW - 1578, NOW - DAY + 1, NOW + 5 * DAY] {
            assert_eq!(
                verdict(Some(&check(Some(m), Some(NOW)))),
                Verdict::Quiet,
                "{m}"
            );
        }
    }

    #[test]
    fn a_day_or_more_is_behind_in_whole_days_rounded_down() {
        let at = |gap| verdict(Some(&check(Some(NOW - gap), Some(NOW))));
        assert_eq!(at(DAY).label().unwrap(), "1 day behind");
        assert_eq!(at(2 * DAY - 1).label().unwrap(), "1 day behind");
        assert_eq!(at(3 * DAY + 7).label().unwrap(), "3 days behind");
        assert_eq!(
            at(3 * DAY).note().unwrap(),
            "core mirror archlinux.cachyos.org is 3 days behind Arch"
        );
        assert!(at(DAY).hint().unwrap().contains("reflector"));
    }

    #[test]
    fn sentences_fit_one_80_column_line() {
        let host = "archlinux.uk.mirror.allworldit.com".to_string();
        let behind = Verdict::Behind {
            host: host.clone(),
            days: 365,
        };
        assert!(behind.note().unwrap().len() + 2 <= 80);
        assert!(behind.hint().unwrap().len() + 4 <= 80);
        assert!(behind.label().unwrap().len() <= 21);
        assert!(Verdict::Unknown { host }.note().unwrap().len() + 2 <= 80);
    }
}
