//! Local date-times in the school's time zone (the server's `TZ`).

use chrono::{Local, NaiveDate, NaiveDateTime};
use serde::{Deserialize, Deserializer};

/// The current wall-clock time in the server's time zone (`TZ`, `Asia/Jakarta` in Docker).
pub fn now() -> NaiveDateTime {
    Local::now().naive_local()
}

/// Parses `2026-12-05T09:00`, `2026-12-05T09:00:00`, or with a fraction (what the date inputs send).
pub fn parse_local_datetime(value: &str) -> Option<NaiveDateTime> {
    let value = value.trim();
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(value, format) {
            return Some(parsed);
        }
    }
    None
}

pub fn parse_local_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d").ok()
}

/// Serde helper for optional local date-times in request bodies.
pub mod opt_datetime {
    use super::*;

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<NaiveDateTime>, D::Error> {
        let raw: Option<String> = Option::deserialize(d)?;
        match raw {
            None => Ok(None),
            Some(s) if s.trim().is_empty() => Ok(None),
            Some(s) => parse_local_datetime(&s)
                .map(Some)
                .ok_or_else(|| serde::de::Error::custom(format!("invalid date-time: {s}"))),
        }
    }
}

/// Serde helper for optional local dates in request bodies.
pub mod opt_date {
    use super::*;

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<NaiveDate>, D::Error> {
        let raw: Option<String> = Option::deserialize(d)?;
        match raw {
            None => Ok(None),
            Some(s) if s.trim().is_empty() => Ok(None),
            Some(s) => parse_local_date(&s)
                .map(Some)
                .ok_or_else(|| serde::de::Error::custom(format!("invalid date: {s}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_formats_the_frontend_sends() {
        let minutes = parse_local_datetime("2026-12-05T09:00").unwrap();
        let seconds = parse_local_datetime("2026-12-05T09:00:00").unwrap();
        let fraction = parse_local_datetime("2026-12-05T09:00:00.250").unwrap();
        assert_eq!(minutes, seconds);
        assert_eq!(fraction.and_utc().timestamp_subsec_millis(), 250);
        assert!(parse_local_datetime("05/12/2026").is_none());
    }
}

/// ISO-8601 local date-time for messages: seconds only when non-zero, fractions in groups of three digits.
pub fn format_local_datetime(value: &NaiveDateTime) -> String {
    use chrono::Timelike;
    let mut out = value.format("%Y-%m-%dT%H:%M").to_string();
    let (sec, nano) = (value.second(), value.nanosecond());
    if sec > 0 || nano > 0 {
        out.push_str(&format!(":{sec:02}"));
        if nano > 0 {
            if nano % 1_000_000 == 0 {
                out.push_str(&format!(".{:03}", nano / 1_000_000));
            } else if nano % 1_000 == 0 {
                out.push_str(&format!(".{:06}", nano / 1_000));
            } else {
                out.push_str(&format!(".{nano:09}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod format_tests {
    use super::*;

    #[test]
    fn formats_local_datetimes_compactly() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        assert_eq!(
            format_local_datetime(&d.and_hms_opt(9, 0, 0).unwrap()),
            "2026-12-05T09:00"
        );
        assert_eq!(
            format_local_datetime(&d.and_hms_opt(9, 0, 30).unwrap()),
            "2026-12-05T09:00:30"
        );
        assert_eq!(
            format_local_datetime(&d.and_hms_milli_opt(9, 0, 30, 123).unwrap()),
            "2026-12-05T09:00:30.123"
        );
        assert_eq!(
            format_local_datetime(&d.and_hms_micro_opt(9, 0, 0, 1).unwrap()),
            "2026-12-05T09:00:00.000001"
        );
    }
}
