//! Small human-facing formatters shared by the CLI (`paclens status`) and the
//! TUI dashboard. Pure and directly unit-tested, so neither caller re-implements
//! byte/time formatting (principle P5: one source of truth).

use chrono::{DateTime, Utc};

/// Format a byte count as a human-readable size (binary units).
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

/// `1 update`, `3 updates`.
pub fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// A coarse "N minutes ago" rendering of a past timestamp.
pub fn relative_time(when: DateTime<Utc>) -> String {
    let secs = Utc::now().signed_duration_since(when).num_seconds().max(0);
    let ago = |unit: i64, noun| format!("{} ago", count((secs / unit) as usize, noun));
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => ago(60, "minute"),
        3600..=86399 => ago(3600, "hour"),
        _ => ago(86400, "day"),
    }
}

/// Text from a tool or a caller as one safe line of at most `most` characters:
/// no control characters, none that draw nothing.
pub fn one_line(text: &str, most: usize) -> String {
    let text = text.replace(|c| !crate::analyzer::prompt::visible(c), " ");
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(most) {
        Some(_) => line.chars().take(most - 1).chain(['…']).collect(),
        None => line,
    }
}

/// Quote one argument for `sh`.
pub fn sh_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// Bash ANSI-C quoting keeps control characters visible on one line.
/// Escape UTF-8 bytes separately for non-ASCII controls.
fn quote_controls(arg: &str) -> String {
    let mut out = String::from("$'");
    for ch in arg.chars() {
        match ch {
            '\n' => out.push_str(r"\n"),
            '\t' => out.push_str(r"\t"),
            '\r' => out.push_str(r"\r"),
            '\\' => out.push_str(r"\\"),
            '\'' => out.push_str(r"\'"),
            c if c.is_control() => {
                for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                    out.push_str(&format!(r"\x{byte:02X}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Display only. The session script still passes the original arguments to sh.
pub fn display_command(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            if arg.chars().any(char::is_control) {
                quote_controls(arg)
            } else if !arg.is_empty()
                && arg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_./-+:,@%=".contains(&b))
            {
                arg.clone()
            } else {
                sh_quote(arg)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn human_bytes_picks_the_right_unit() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.00 KiB");
        assert_eq!(human_bytes(1536), "1.50 KiB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.00 MiB");
        assert_eq!(human_bytes(1024u64.pow(3)), "1.00 GiB");
    }

    #[test]
    fn a_callers_text_becomes_one_safe_line() {
        assert_eq!(one_line(" a\x1b[2J\nb\u{202e}\tc ", 20), "a [2J b c");
        assert_eq!(one_line("aäöü", 4), "aäöü");
        assert_eq!(one_line("aäöüx", 4), "aäö…");
        assert_eq!(one_line("\n\x07", 4), "");
    }

    #[test]
    fn relative_time_buckets_by_magnitude() {
        let now = Utc::now();
        assert_eq!(relative_time(now), "just now");
        assert_eq!(relative_time(now - Duration::minutes(5)), "5 minutes ago");
        assert_eq!(relative_time(now - Duration::hours(3)), "3 hours ago");
        assert_eq!(relative_time(now - Duration::days(2)), "2 days ago");
    }
}
