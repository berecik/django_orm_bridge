//! The JSON form of `DateTimeField` and `TimeField` columns, as Django writes them
//! (`datetime.isoformat()`): a datetime with a numeric offset, `+00:00` for UTC where chrono's
//! own serde writes `Z`, and the seconds' fraction as six digits when there is one, none when
//! there is not (chrono writes three, six or nine). Reading accepts `Z` and any fraction.

use chrono::{Datelike, Offset, Timelike};
use serde::{Deserialize, Deserializer, Serializer};

use crate::types::{DateTime, Time};

/// The fraction of a second as Python writes it: none, or microseconds (nanoseconds when the
/// value holds more than Python can).
fn fraction(nanos: u32) -> String {
    let nanos = nanos % 1_000_000_000; // a leap second (never read: refused) is not a fraction
    match nanos {
        0 => String::new(),
        n if n.is_multiple_of(1000) => format!(".{:06}", n / 1000),
        n => format!(".{n:09}"),
    }
}

fn time_text(t: &Time) -> String {
    format!(
        "{:02}:{:02}:{:02}{}",
        t.hour(),
        t.minute(),
        t.second(),
        fraction(t.nanosecond())
    )
}

fn offset_text(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let s = seconds.unsigned_abs();
    let text = format!("{sign}{:02}:{:02}", s / 3600, s / 60 % 60);
    if s.is_multiple_of(60) {
        text
    } else {
        format!("{text}:{:02}", s % 60)
    }
}

/// A datetime as Django writes it: `2026-12-14T20:23:07.038225+00:00`.
pub fn datetime_text(value: &DateTime) -> String {
    let local = value.naive_local();
    format!(
        "{:04}-{:02}-{:02}T{}{}",
        local.year(),
        local.month(),
        local.day(),
        time_text(&local.time()),
        offset_text(value.offset().fix().local_minus_utc())
    )
}

/// RFC 3339 (`Z` or `+hh:mm`), or an offset with seconds (`-05:50:36`), which Python writes for
/// an old local mean time and RFC 3339 has no room for.
/// A leap second (`23:59:60`), which chrono reads as a second's 1_000_000_000th nanosecond and
/// would write back as `23:59:59`: refused, as Python has none.
fn no_leap_second(nanos: u32, text: &str) -> Result<(), String> {
    if nanos >= 1_000_000_000 {
        Err(format!(
            "a leap second, which Python has no value for: {text}"
        ))
    } else {
        Ok(())
    }
}

fn parse_datetime(text: &str) -> Result<DateTime, String> {
    let value = parse_datetime_any(text)?;
    no_leap_second(value.nanosecond(), text)?;
    Ok(value)
}

fn parse_time(text: &str) -> Result<Time, String> {
    let value: Time = text.parse().map_err(|e| format!("{e}: {text}"))?;
    no_leap_second(value.nanosecond(), text)?;
    Ok(value)
}

fn parse_datetime_any(text: &str) -> Result<DateTime, String> {
    let rfc3339 = DateTime::parse_from_rfc3339(text).map_err(|e| format!("{e}: {text}"));
    if rfc3339.is_ok() || text.len() < 9 || !text.is_char_boundary(text.len() - 9) {
        return rfc3339;
    }
    let (local, offset) = text.split_at(text.len() - 9);
    let b = offset.as_bytes();
    let digits = |i: usize| -> Option<i32> {
        let pair = offset.get(i..i + 2)?;
        pair.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| pair.parse().ok())?
    };
    let seconds = match (b[0], b[3], b[6], digits(1), digits(4), digits(7)) {
        (b'+' | b'-', b':', b':', Some(h), Some(m), Some(s)) => {
            (h * 3600 + m * 60 + s) * if b[0] == b'-' { -1 } else { 1 }
        }
        _ => return rfc3339,
    };
    let naive = DateTime::parse_from_rfc3339(&format!("{local}+00:00"))
        .map_err(|e| format!("{e}: {text}"))?
        .naive_utc();
    let zone = chrono::FixedOffset::east_opt(seconds)
        .ok_or_else(|| format!("offset out of range: {text}"))?;
    naive
        .and_local_timezone(zone)
        .single()
        .ok_or_else(|| format!("no such local time: {text}"))
}

/// `#[serde(with = "django_orm_bridge::serde_datetime")]` for a `DateTimeField`.
///
/// Writes the text Django writes (`datetime.isoformat()`): a numeric offset, `+00:00` for UTC
/// where chrono's own serde writes `Z`, and the seconds' fraction as six digits when there is
/// one, none when there is not. Reads `Z` and any fraction too.
pub mod serde_datetime {
    use super::*;

    /// Writes the datetime as Django does.
    pub fn serialize<S: Serializer>(value: &DateTime, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&datetime_text(value))
    }

    /// Reads an ISO 8601 datetime with an offset or `Z`.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DateTime, D::Error> {
        parse_datetime(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }

    /// The same for a nullable column: `null` for `None`.
    pub mod option {
        use super::super::*;

        /// Writes the datetime, or `null`.
        pub fn serialize<S: Serializer>(
            value: &Option<DateTime>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match value {
                Some(value) => serializer.serialize_str(&datetime_text(value)),
                None => serializer.serialize_none(),
            }
        }

        /// Reads a datetime or `null`.
        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<DateTime>, D::Error> {
            Option::<String>::deserialize(deserializer)?
                .map(|text| parse_datetime(&text).map_err(serde::de::Error::custom))
                .transpose()
        }
    }
}

/// `#[serde(with = "django_orm_bridge::serde_time")]` for a `TimeField`.
///
/// Writes the text Django writes (`time.isoformat()`): the fraction as six digits when there is
/// one, none when there is not. Reads any fraction.
pub mod serde_time {
    use super::*;

    /// Writes the time as Django does.
    pub fn serialize<S: Serializer>(value: &Time, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&time_text(value))
    }

    /// Reads a time with any fraction.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Time, D::Error> {
        parse_time(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }

    /// The same for a nullable column: `null` for `None`.
    pub mod option {
        use super::super::*;

        /// Writes the time, or `null`.
        pub fn serialize<S: Serializer>(
            value: &Option<Time>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match value {
                Some(value) => serializer.serialize_str(&time_text(value)),
                None => serializer.serialize_none(),
            }
        }

        /// Reads a time or `null`.
        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Time>, D::Error> {
            Option::<String>::deserialize(deserializer)?
                .map(|text| parse_time(&text).map_err(serde::de::Error::custom))
                .transpose()
        }
    }
}
