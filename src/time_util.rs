//! Time helpers. All reset/expiry instants are normalised to an absolute
//! `jiff::Timestamp` at the parse boundary; the UI only ever shows *deltas*
//! ("resets in 2h14m", "updated 14s ago") so timezone/DST never matters.

use jiff::Timestamp;

pub fn now() -> Timestamp {
    Timestamp::now()
}

pub fn from_unix_secs(s: i64) -> Option<Timestamp> {
    Timestamp::from_second(s).ok()
}

pub fn from_unix_millis(ms: i64) -> Option<Timestamp> {
    Timestamp::from_millisecond(ms).ok()
}

/// Parse an RFC 3339 / ISO 8601 string (e.g. `2026-05-29T10:18:29Z`).
pub fn parse_rfc3339(s: &str) -> Option<Timestamp> {
    s.trim().parse::<Timestamp>().ok()
}

/// Seconds from now until `ts` (negative if in the past).
pub fn secs_until(ts: Timestamp) -> i64 {
    ts.as_second() - now().as_second()
}

/// Seconds elapsed since `ts` (negative if in the future).
pub fn secs_since(ts: Timestamp) -> i64 {
    now().as_second() - ts.as_second()
}

/// Compact, two-unit duration: "3d 5h", "2h14m", "7m", "12s".
pub fn fmt_compact(secs: i64) -> String {
    let secs = secs.max(0);
    let d = secs / 86_400;
    let h = (secs % 86_400) / 3_600;
    let m = (secs % 3_600) / 60;
    let s = secs % 60;
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h{m:02}m")
    } else if m > 0 {
        format!("{m}m{s:02}s")
    } else {
        format!("{s}s")
    }
}

/// "resets 2h14m" / "resetting…" / "resets —" for an optional reset time.
pub fn fmt_reset(resets_at: Option<Timestamp>) -> String {
    match resets_at {
        None => "resets —".to_string(),
        Some(ts) => {
            let secs = secs_until(ts);
            if secs <= 0 {
                "resetting…".to_string()
            } else {
                format!("resets {}", fmt_compact(secs))
            }
        }
    }
}

/// Short age string for "updated Xs ago" footers/badges.
pub fn fmt_age(ts: Timestamp) -> String {
    let secs = secs_since(ts).max(0);
    let d = secs / 86_400;
    let h = (secs % 86_400) / 3_600;
    let m = (secs % 3_600) / 60;
    let s = secs % 60;
    if d > 0 {
        format!("{d}d")
    } else if h > 0 {
        format!("{h}h{m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_durations() {
        assert_eq!(fmt_compact(0), "0s");
        assert_eq!(fmt_compact(45), "45s");
        assert_eq!(fmt_compact(60), "1m00s");
        assert_eq!(fmt_compact(8 * 60 + 5), "8m05s");
        assert_eq!(fmt_compact(3600), "1h00m");
        assert_eq!(fmt_compact(2 * 3600 + 14 * 60), "2h14m");
        assert_eq!(fmt_compact(86_400), "1d 0h");
        assert_eq!(fmt_compact(3 * 86_400 + 5 * 3600), "3d 5h");
        assert_eq!(fmt_compact(-100), "0s");
    }

    #[test]
    fn reset_formatting() {
        assert_eq!(fmt_reset(None), "resets —");
        let past = from_unix_secs(now().as_second() - 10).unwrap();
        assert_eq!(fmt_reset(Some(past)), "resetting…");
        let future = from_unix_secs(now().as_second() + 3600).unwrap();
        assert!(fmt_reset(Some(future)).starts_with("resets "));
    }
}
