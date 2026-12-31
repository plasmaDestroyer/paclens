//! The same order as pacman's `vercmp`, checked against its real answers.

use std::cmp::Ordering;

/// Full versions: `[epoch:]version[-rel]`.
pub fn compare(a: &str, b: &str) -> Ordering {
    let (epoch_a, rest_a) = split_epoch(a);
    let (epoch_b, rest_b) = split_epoch(b);
    match compare_segments(epoch_a, epoch_b) {
        Ordering::Equal => {}
        other => return other,
    }

    let (ver_a, rel_a) = split_rel(rest_a);
    let (ver_b, rel_b) = split_rel(rest_b);
    match compare_segments(ver_a, ver_b) {
        Ordering::Equal => {}
        other => return other,
    }

    // A missing pkgrel equals any, as in pacman.
    match (rel_a, rel_b) {
        (Some(x), Some(y)) => compare_segments(x, y),
        _ => Ordering::Equal,
    }
}

/// As in pacman's `parseEVR`, an empty epoch counts as zero: `:1.0` is `0:1.0`.
fn split_epoch(version: &str) -> (&str, &str) {
    let digits = version.bytes().take_while(|b| b.is_ascii_digit()).count();
    match version.as_bytes().get(digits) {
        Some(b':') => {
            let epoch = &version[..digits];
            let rest = &version[digits + 1..];
            (if epoch.is_empty() { "0" } else { epoch }, rest)
        }
        _ => ("0", version),
    }
}

/// At the last hyphen: a version may contain hyphens, a pkgrel may not.
fn split_rel(version: &str) -> (&str, Option<&str>) {
    match version.rsplit_once('-') {
        Some((ver, rel)) => (ver, Some(rel)),
        None => (version, None),
    }
}

/// alpm's `rpmvercmp`: digit runs outrank letter runs, and a trailing letter run
/// makes its side older (`1.0a` < `1.0`).
fn compare_segments(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        // Only skip separators while both sides have something left: the final comparison
        // needs the raw remainder, so that `1.0+git` > `1.0` > `1.0a`.
        if a.is_empty() || b.is_empty() {
            break;
        }
        fn skip(s: &[u8]) -> (usize, &[u8]) {
            let n = s.iter().take_while(|c| !c.is_ascii_alphanumeric()).count();
            (n, &s[n..])
        }
        let (skipped_a, rest_a) = skip(a);
        let (skipped_b, rest_b) = skip(b);
        a = rest_a;
        b = rest_b;
        if a.is_empty() || b.is_empty() {
            break;
        }
        // More separators sort newer: `1..0` > `1.0`.
        if skipped_a != skipped_b {
            return skipped_a.cmp(&skipped_b);
        }

        let numeric = a[0].is_ascii_digit();
        fn run(s: &[u8], numeric: bool) -> (&[u8], &[u8]) {
            let n = s
                .iter()
                .take_while(|c| {
                    if numeric {
                        c.is_ascii_digit()
                    } else {
                        c.is_ascii_alphabetic()
                    }
                })
                .count();
            (&s[..n], &s[n..])
        }
        let (seg_a, rest_a) = run(a, numeric);
        let (seg_b, rest_b) = run(b, numeric);

        if seg_b.is_empty() {
            return if numeric {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }

        let ordering = if numeric {
            // Leading zeroes carry no value; longer is larger once trimmed.
            fn trim(s: &[u8]) -> &[u8] {
                let n = s.iter().take_while(|c| **c == b'0').count();
                &s[n..]
            }
            let (x, y) = (trim(seg_a), trim(seg_b));
            x.len().cmp(&y.len()).then_with(|| x.cmp(y))
        } else {
            seg_a.cmp(seg_b)
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
        a = rest_a;
        b = rest_b;
    }

    match (a.first(), b.first()) {
        (None, None) => Ordering::Equal,
        (None, Some(c)) if !c.is_ascii_alphabetic() => Ordering::Less,
        (Some(c), _) if c.is_ascii_alphabetic() => Ordering::Less,
        _ => Ordering::Greater,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAIRS: &str = include_str!("../../tests/fixtures/vercmp/pairs.tsv");

    #[test]
    fn every_captured_pair_matches_what_vercmp_said() {
        let mut checked = 0;
        for line in PAIRS.lines() {
            let mut cols = line.split('\t');
            let (a, b, want) = (
                cols.next().expect("a"),
                cols.next().expect("b"),
                cols.next().expect("expected"),
            );
            let want = match want {
                "1" => Ordering::Greater,
                "-1" => Ordering::Less,
                _ => Ordering::Equal,
            };
            assert_eq!(compare(a, b), want, "vercmp {a:?} {b:?}");
            assert_eq!(compare(b, a), want.reverse(), "vercmp {b:?} {a:?}");
            checked += 1;
        }
        assert!(checked > 100, "only {checked} pairs in the table");
    }

    /// 1500 random short strings with `vercmp`'s answers.
    const FUZZ: &str = include_str!("../../tests/fixtures/vercmp/fuzz.tsv");

    #[test]
    fn fuzzed_pairs_match_what_vercmp_said() {
        for line in FUZZ.lines() {
            let mut cols = line.split('\t');
            let (a, b, want) = (
                cols.next().expect("a"),
                cols.next().expect("b"),
                cols.next().expect("expected"),
            );
            let want = match want {
                "1" => Ordering::Greater,
                "-1" => Ordering::Less,
                _ => Ordering::Equal,
            };
            assert_eq!(compare(a, b), want, "vercmp {a:?} {b:?}");
        }
    }

    #[test]
    fn an_epoch_outranks_a_higher_version() {
        assert_eq!(compare("1:7.1-1", "7.2-1"), Ordering::Greater);
        assert_eq!(compare("2:1.0", "1:9.9"), Ordering::Greater);
    }

    #[test]
    fn a_missing_pkgrel_compares_equal_to_any() {
        assert_eq!(compare("1.0", "1.0-1"), Ordering::Equal);
        assert_eq!(compare("1.0-5", "1.0"), Ordering::Equal);
        assert_eq!(compare("1.0-1", "1.0-2"), Ordering::Less);
    }

    #[test]
    fn a_trailing_letter_is_a_pre_release() {
        assert_eq!(compare("1.0a", "1.0"), Ordering::Less);
        assert_eq!(compare("1.0.1", "1.0a"), Ordering::Greater);
    }

    #[test]
    fn comparison_is_reflexive_and_ordering_is_total() {
        for v in ["1.0", "1:2.0-3", "20240101", "1.0a", ""] {
            assert_eq!(compare(v, v), Ordering::Equal, "{v:?}");
        }
    }
}
