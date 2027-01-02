//! Reads `pacman.log` text, which may start in the middle of a transaction.

use chrono::{DateTime, FixedOffset};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Installed,
    Upgraded,
    Removed,
    Reinstalled,
    Downgraded,
}

impl EventKind {
    pub fn label(self) -> &'static str {
        match self {
            EventKind::Installed => "installed",
            EventKind::Upgraded => "upgraded",
            EventKind::Removed => "removed",
            EventKind::Reinstalled => "reinstalled",
            EventKind::Downgraded => "downgraded",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "installed" => EventKind::Installed,
            "upgraded" => EventKind::Upgraded,
            "removed" => EventKind::Removed,
            "reinstalled" => EventKind::Reinstalled,
            "downgraded" => EventKind::Downgraded,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageEvent {
    pub at: DateTime<FixedOffset>,
    pub kind: EventKind,
    pub name: String,
    pub from: Option<String>,
    /// For a removal, the version that went away.
    pub to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    pub started: DateTime<FixedOffset>,
    /// `None` for an interrupted transaction.
    pub completed: Option<DateTime<FixedOffset>>,
    pub events: Vec<PackageEvent>,
}

impl Transaction {
    /// `(installed, upgraded, removed, downgraded)`: a reinstall counts as an install.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let mut counts = (0, 0, 0, 0);
        for e in &self.events {
            match e.kind {
                EventKind::Installed | EventKind::Reinstalled => counts.0 += 1,
                EventKind::Upgraded => counts.1 += 1,
                EventKind::Removed => counts.2 += 1,
                EventKind::Downgraded => counts.3 += 1,
            }
        }
        counts
    }
}

fn summarize_counts(
    (installed, upgraded, removed, downgraded): (usize, usize, usize, usize),
) -> String {
    let mut parts = Vec::new();
    if upgraded > 0 {
        parts.push(format!("{upgraded} upgraded"));
    }
    if downgraded > 0 {
        parts.push(format!("{downgraded} downgraded"));
    }
    if installed > 0 {
        parts.push(format!("{installed} installed"));
    }
    if removed > 0 {
        parts.push(format!("{removed} removed"));
    }
    parts.join(", ")
}

/// An AUR helper runs one `pacman -U` per built package, with the build in between.
/// 15 minutes covers an ordinary build.
const RUN_GAP_SECS: i64 = 15 * 60;

/// Newest first. Inferred: pacman logs no run boundary.
pub type Run<'a> = &'a [Transaction];

pub fn runs(transactions: &[Transaction]) -> Vec<Run<'_>> {
    let gap = chrono::TimeDelta::seconds(RUN_GAP_SECS);
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..transactions.len() {
        let newer = &transactions[i - 1];
        let older = &transactions[i];
        let ended = older.completed.unwrap_or(older.started);
        if newer.started - ended > gap {
            out.push(&transactions[start..i]);
            start = i;
        }
    }
    if start < transactions.len() {
        out.push(&transactions[start..]);
    }
    out
}

pub fn run_started(run: Run<'_>) -> Option<DateTime<FixedOffset>> {
    run.last().map(|tx| tx.started)
}

pub fn run_ended(run: Run<'_>) -> Option<DateTime<FixedOffset>> {
    run.first().and_then(|tx| tx.completed)
}

pub fn run_events(run: Run<'_>) -> Vec<&PackageEvent> {
    run.iter().flat_map(|tx| tx.events.iter()).collect()
}

pub fn run_summary(run: Run<'_>) -> String {
    summarize_counts(run_counts(run))
}

fn run_counts(run: Run<'_>) -> (usize, usize, usize, usize) {
    run.iter().fold((0, 0, 0, 0), |acc, tx| {
        let c = tx.counts();
        (acc.0 + c.0, acc.1 + c.1, acc.2 + c.2, acc.3 + c.3)
    })
}

pub fn run_summary_compact(run: Run<'_>) -> String {
    let (installed, upgraded, removed, downgraded) = run_counts(run);
    let mut parts = Vec::new();
    if upgraded > 0 {
        parts.push(format!("↑{upgraded}"));
    }
    if downgraded > 0 {
        parts.push(format!("↓{downgraded}"));
    }
    if installed > 0 {
        parts.push(format!("+{installed}"));
    }
    if removed > 0 {
        parts.push(format!("−{removed}"));
    }
    if parts.is_empty() {
        "no package changes".to_string()
    } else {
        parts.join(" ")
    }
}

/// pacman writes `+0530` without a colon, which RFC 3339 parsing rejects.
/// The offset is kept: the reader remembers the local time, not UTC.
pub(crate) fn split_line(line: &str) -> Option<(DateTime<FixedOffset>, &str)> {
    let rest = line.strip_prefix('[')?;
    let (stamp, rest) = rest.split_once("] ")?;
    let at = DateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M:%S%z").ok()?;
    Some((at, rest))
}

pub(crate) fn parse_event(at: DateTime<FixedOffset>, rest: &str) -> Option<PackageEvent> {
    let rest = rest.strip_prefix("[ALPM] ")?;
    let (word, rest) = rest.split_once(' ')?;
    let kind = EventKind::parse(word)?;
    let (name, versions) = rest.split_once(" (")?;
    let versions = versions.strip_suffix(')')?;
    let (from, to) = match versions.split_once(" -> ") {
        Some((from, to)) => (Some(from.to_string()), Some(to.to_string())),
        None => (None, Some(versions.to_string())),
    };
    Some(PackageEvent {
        at,
        kind,
        name: name.to_string(),
        from,
        to,
    })
}

/// Newest first. Events before the first `transaction started` are dropped.
pub fn parse(log: &str) -> Vec<Transaction> {
    let mut out: Vec<Transaction> = Vec::new();
    let mut current: Option<Transaction> = None;
    for line in log.lines() {
        let Some((at, rest)) = split_line(line) else {
            continue;
        };
        match rest {
            "[ALPM] transaction started" => {
                // An unfinished transaction is kept: a failed upgrade is the one worth seeing.
                if let Some(open) = current.take() {
                    out.push(open);
                }
                current = Some(Transaction {
                    started: at,
                    completed: None,
                    events: Vec::new(),
                });
            }
            "[ALPM] transaction completed" => {
                if let Some(mut open) = current.take() {
                    open.completed = Some(at);
                    out.push(open);
                }
            }
            _ => {
                if let (Some(tx), Some(event)) = (current.as_mut(), parse_event(at, rest)) {
                    tx.events.push(event);
                }
            }
        }
    }
    if let Some(open) = current.take() {
        out.push(open);
    }
    out.retain(|tx| !tx.events.is_empty());
    out.reverse();
    out
}

/// Upgrades last: there can be hundreds, and they would bury a removal.
const GROUP_ORDER: [EventKind; 5] = [
    EventKind::Removed,
    EventKind::Downgraded,
    EventKind::Reinstalled,
    EventKind::Installed,
    EventKind::Upgraded,
];

pub fn grouped<'a>(events: &[&'a PackageEvent]) -> Vec<(EventKind, Vec<&'a PackageEvent>)> {
    GROUP_ORDER
        .iter()
        .filter_map(|kind| {
            let mut events: Vec<&PackageEvent> =
                events.iter().copied().filter(|e| e.kind == *kind).collect();
            if events.is_empty() {
                return None;
            }
            events.sort_by(|a, b| a.name.cmp(&b.name));
            Some((*kind, events))
        })
        .collect()
}

/// A failed one leaves the system between two versions, where nothing should be restarted.
pub fn last_transaction_finished(log: &str) -> Option<bool> {
    // From the start of the line: a scriptlet can print the same words.
    let last = |line: &str| {
        let end = split_line(line)?.1.strip_prefix("[ALPM] transaction ")?;
        Some(end == "completed")
    };
    log.lines().rev().find_map(last)
}

pub fn package_history<'a>(transactions: &'a [Transaction], name: &str) -> Vec<&'a PackageEvent> {
    transactions
        .iter()
        .flat_map(|tx| tx.events.iter())
        .filter(|e| e.name == name)
        .collect()
}

/// `None` means the text has no events for it, not that it was never installed.
pub fn package_summary(transactions: &[Transaction], name: &str) -> Option<String> {
    let events = package_history(transactions, name);
    let (first, last) = (events.last()?, events.first()?);
    let upgrades = events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Upgraded | EventKind::Downgraded))
        .count();
    let arrived = format!("{} {}", first.kind.label(), first.at.format("%Y-%m-%d"));
    Some(match upgrades {
        0 => arrived,
        1 => format!(
            "{arrived}, upgraded once, last {}",
            last.at.format("%Y-%m-%d")
        ),
        n => format!(
            "{arrived}, upgraded {n} times, last {}",
            last.at.format("%Y-%m-%d")
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECENT: &str = include_str!("../../tests/fixtures/pacman-log/recent.log");
    const REMOVAL: &str = include_str!("../../tests/fixtures/pacman-log/removal.log");

    #[test]
    fn an_unfinished_transaction_is_told_from_a_finished_one() {
        let t = "[2026-09-05T09:14:00+0530]";
        let log = |end: &str| {
            format!(
                "{t} [ALPM] transaction started\n{t} [ALPM] {end}\n{t} [ALPM-SCRIPTLET] x: [ALPM] transaction completed\n"
            )
        };
        assert_eq!(
            last_transaction_finished(&log("transaction completed")),
            Some(true)
        );
        for end in [
            "transaction failed",
            "transaction interrupted",
            "upgraded a",
        ] {
            assert_eq!(last_transaction_finished(&log(end)), Some(false), "{end}");
        }
        assert_eq!(last_transaction_finished(""), None);
    }

    #[test]
    fn grouping_puts_the_rare_kinds_first_and_sorts_within_a_group() {
        let log = "\
[2026-09-05T09:14:00+0530] [ALPM] transaction started
[2026-09-05T09:14:01+0530] [ALPM] upgraded zsh (5.9-1 -> 5.9-2)
[2026-09-05T09:14:02+0530] [ALPM] upgraded firefox (1.0-1 -> 2.0-1)
[2026-09-05T09:14:03+0530] [ALPM] installed ttf-fira-code (2.0-1)
[2026-09-05T09:14:04+0530] [ALPM] removed obsolete-thing (1.0-1)
[2026-09-05T09:14:05+0530] [ALPM] transaction completed
";
        let txs = parse(log);
        let groups = grouped(&run_events(&txs[..1]));
        let kinds: Vec<EventKind> = groups.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            kinds,
            vec![
                EventKind::Removed,
                EventKind::Installed,
                EventKind::Upgraded
            ],
            "a removal must not sit below the upgrades that buried it"
        );
        let upgraded: Vec<&str> = groups[2].1.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(upgraded, vec!["firefox", "zsh"], "sorted within the group");
    }

    #[test]
    fn grouping_a_transaction_of_one_kind_yields_one_group() {
        let txs = parse(REMOVAL);
        for tx in &txs {
            let groups = grouped(&run_events(std::slice::from_ref(tx)));
            assert!(!groups.is_empty(), "a parsed transaction has events");
            assert_eq!(
                groups.iter().map(|(_, e)| e.len()).sum::<usize>(),
                tx.events.len(),
                "grouping must not drop or duplicate an event"
            );
        }
    }

    /// One paru run: a `-Syu` batch, a make dependency, then one `pacman -U` per AUR package.
    const PARU_RUN: &str = "\
[2026-09-07T19:57:50+0530] [ALPM] transaction started
[2026-09-07T19:57:51+0530] [ALPM] upgraded vlc (3.0.23-13 -> 3.0.23-14)
[2026-09-07T19:57:51+0530] [ALPM] transaction completed
[2026-09-07T19:58:48+0530] [ALPM] transaction started
[2026-09-07T19:58:48+0530] [ALPM] installed go-md2man (2.0.7-2)
[2026-09-07T19:58:49+0530] [ALPM] transaction completed
[2026-09-07T20:01:51+0530] [ALPM] transaction started
[2026-09-07T20:01:52+0530] [ALPM] upgraded antigravity (2.11.0-1 -> 2.12.2-1)
[2026-09-07T20:01:52+0530] [ALPM] transaction completed
[2026-09-07T20:03:28+0530] [ALPM] transaction started
[2026-09-07T20:03:29+0530] [ALPM] upgraded t3code-bin (0.0.38-1 -> 0.0.39-1)
[2026-09-07T20:03:29+0530] [ALPM] transaction completed
";

    #[test]
    fn one_helper_run_is_one_run_however_many_transactions_it_wrote() {
        let txs = parse(PARU_RUN);
        assert_eq!(txs.len(), 4, "alpm wrote a transaction per package");
        let runs = runs(&txs);
        assert_eq!(runs.len(), 1, "the user did this once");
        let run = runs[0];
        assert_eq!(run_summary(run), "3 upgraded, 1 installed");
        assert_eq!(run_summary_compact(run), "↑3 +1");
        assert_eq!(
            run_started(run).expect("start").format("%H:%M").to_string(),
            "19:57"
        );
        assert_eq!(
            run_ended(run).expect("end").format("%H:%M").to_string(),
            "20:03"
        );
        assert_eq!(run_events(run).len(), 4);
    }

    #[test]
    fn a_gap_longer_than_a_build_starts_a_new_run() {
        let mut log = PARU_RUN.to_string();
        log.push_str(
            "\
[2026-09-07T21:30:00+0530] [ALPM] transaction started
[2026-09-07T21:30:01+0530] [ALPM] installed later-thing (1.0-1)
[2026-09-07T21:30:02+0530] [ALPM] transaction completed
",
        );
        let txs = parse(&log);
        let runs = runs(&txs);
        assert_eq!(runs.len(), 2, "87 minutes apart is not one run");
        assert_eq!(run_summary(runs[0]), "1 installed");
        assert_eq!(run_summary(runs[1]), "3 upgraded, 1 installed");
    }

    #[test]
    fn an_empty_log_has_no_runs() {
        assert!(runs(&[]).is_empty());
    }

    #[test]
    fn a_run_keeps_every_transaction_it_holds() {
        let txs = parse(PARU_RUN);
        let total: usize = runs(&txs).iter().map(|r| r.len()).sum();
        assert_eq!(total, txs.len(), "grouping must not drop a transaction");
    }

    #[test]
    fn a_real_log_tail_parses_into_transactions_newest_first() {
        let txs = parse(RECENT);
        assert!(
            txs.len() >= 2,
            "expected several transactions, got {}",
            txs.len()
        );
        assert!(
            txs[0].started >= txs[1].started,
            "transactions must come newest first"
        );
        assert!(
            txs.iter().all(|t| !t.events.is_empty()),
            "an empty transaction answers nothing and should be dropped"
        );
    }

    #[test]
    fn upgrade_lines_carry_both_versions() {
        let txs = parse(RECENT);
        let event = txs
            .iter()
            .flat_map(|t| t.events.iter())
            .find(|e| e.kind == EventKind::Upgraded)
            .expect("the fixture has an upgrade");
        assert!(event.from.is_some(), "no old version: {event:?}");
        assert!(event.to.is_some(), "no new version: {event:?}");
        assert_ne!(event.from, event.to);
    }

    #[test]
    fn installs_and_removals_are_told_apart() {
        let txs = parse(REMOVAL);
        let kinds: Vec<EventKind> = txs
            .iter()
            .flat_map(|t| t.events.iter())
            .map(|e| e.kind)
            .collect();
        assert!(kinds.contains(&EventKind::Removed), "fixture has a removal");
        let removed = txs
            .iter()
            .flat_map(|t| t.events.iter())
            .find(|e| e.kind == EventKind::Removed)
            .expect("a removal");
        assert!(removed.to.is_some());
        assert!(removed.from.is_none());
    }

    #[test]
    fn the_hand_written_shapes_parse_exactly() {
        let log = "\
[2026-09-04T17:12:32+0530] [ALPM] transaction started
[2026-09-04T17:12:34+0530] [ALPM] upgraded perf (7.2.2-1 -> 7.2.3-1)
[2026-09-04T17:12:34+0530] [ALPM] installed matugen (4.2.0-1.1)
[2026-09-04T17:12:34+0530] [ALPM] removed gone (1.0-1)
[2026-09-04T17:12:34+0530] [ALPM] downgraded back (2.0-1 -> 1.0-1)
[2026-09-04T17:12:35+0530] [ALPM] transaction completed
";
        let txs = parse(log);
        assert_eq!(txs.len(), 1);
        let tx = &txs[0];
        assert!(tx.completed.is_some());
        assert_eq!(tx.counts(), (1, 1, 1, 1));
        assert_eq!(tx.events[0].name, "perf");
        assert_eq!(tx.events[0].from.as_deref(), Some("7.2.2-1"));
        assert_eq!(tx.events[0].to.as_deref(), Some("7.2.3-1"));
        assert_eq!(tx.events[1].to.as_deref(), Some("4.2.0-1.1"));
        assert_eq!(tx.events[1].from, None);
    }

    #[test]
    fn hooks_scriptlets_and_pacman_chatter_are_not_events() {
        let log = "\
[2026-09-04T11:49:47+0530] [ALPM] transaction started
[2026-09-04T11:49:47+0530] [ALPM-SCRIPTLET] ==> root: 451
[2026-09-04T11:49:47+0530] [ALPM] running '10-limine-snapper-lock.hook'...
[2026-09-04T11:49:47+0530] [PACMAN] Running 'pacman -Syu'
[2026-09-04T11:49:48+0530] [ALPM] installed real (1.0-1)
[2026-09-04T11:49:48+0530] [ALPM] transaction completed
";
        let txs = parse(log);
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0].events.len(), 1, "only the package line is an event");
        assert_eq!(txs[0].events[0].name, "real");
    }

    #[test]
    fn a_truncated_log_keeps_what_it_can() {
        let log = "\
[2026-09-04T11:49:47+0530] [ALPM] upgraded orphaned (1.0-1 -> 1.0-2)
[2026-09-04T11:49:47+0530] [ALPM] transaction started
[2026-09-04T11:49:48+0530] [ALPM] installed kept (1.0-1)
";
        let txs = parse(log);
        assert_eq!(txs.len(), 1);
        assert_eq!(txs[0].events[0].name, "kept");
        assert_eq!(
            txs[0].completed, None,
            "an interrupted upgrade is the one worth seeing, not one to drop"
        );
    }

    #[test]
    fn malformed_lines_are_skipped_rather_than_guessed_at() {
        let log = "\
not a log line at all
[garbage] [ALPM] installed x (1.0-1)
[2026-09-04T11:49:47+0530] [ALPM] transaction started
[2026-09-04T11:49:47+0530] [ALPM] upgraded broken (no arrow here)
[2026-09-04T11:49:47+0530] [ALPM] upgraded truncated (
[2026-09-04T11:49:48+0530] [ALPM] installed fine (1.0-1)
";
        let txs = parse(log);
        assert_eq!(txs.len(), 1);
        let names: Vec<&str> = txs[0].events.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["broken", "fine"]);
        assert_eq!(txs[0].events[0].to.as_deref(), Some("no arrow here"));
    }

    #[test]
    fn timestamps_keep_the_clock_the_log_wrote() {
        let log = "\
[2026-09-04T17:12:32+0530] [ALPM] transaction started
[2026-09-04T17:12:34+0530] [ALPM] upgraded perf (7.2.2-1 -> 7.2.3-1)
[2026-09-04T17:12:35+0530] [ALPM] transaction completed
";
        let txs = parse(log);
        assert_eq!(txs[0].started.format("%H:%M").to_string(), "17:12");
        assert_eq!(
            txs[0].events[0].at.format("%Y-%m-%d %H:%M").to_string(),
            "2026-09-04 17:12"
        );
    }

    #[test]
    fn a_packages_history_reads_as_a_sentence() {
        let log = "\
[2026-03-14T10:00:00+0000] [ALPM] transaction started
[2026-03-14T10:00:01+0000] [ALPM] installed firefox (120.0-1)
[2026-03-14T10:00:02+0000] [ALPM] transaction completed
[2026-05-02T10:00:00+0000] [ALPM] transaction started
[2026-05-02T10:00:01+0000] [ALPM] upgraded firefox (120.0-1 -> 121.0-1)
[2026-05-02T10:00:02+0000] [ALPM] transaction completed
[2026-07-02T10:00:00+0000] [ALPM] transaction started
[2026-07-02T10:00:01+0000] [ALPM] upgraded firefox (121.0-1 -> 122.0-1)
[2026-07-02T10:00:02+0000] [ALPM] transaction completed
";
        let txs = parse(log);
        let summary = package_summary(&txs, "firefox").expect("history");
        assert!(summary.contains("installed 2026-03-14"), "{summary}");
        assert!(summary.contains("upgraded 2 times"), "{summary}");
        assert!(summary.contains("last 2026-07-02"), "{summary}");
        assert_eq!(package_history(&txs, "firefox").len(), 3);
        assert_eq!(package_summary(&txs, "nothing"), None);
    }
}
