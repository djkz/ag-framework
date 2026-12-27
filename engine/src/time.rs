//! Compiler-locked civil calendar days and UTC instants.
//!
//! Neither type exposes ambient wall-clock access, raw epoch integers, or
//! implicit conversion to the other. Server-side posting code obtains both
//! together from [`crate::pg::Grant::posting_time`] using the database
//! transaction timestamp and `Store::BUSINESS_TIMEZONE`.

use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, TimeDelta, Timelike, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::{fmt, str::FromStr};

const MIN_YEAR: i32 = 1;
const MAX_YEAR: i32 = 9999;

/// A proleptic Gregorian calendar date (`YYYY-MM-DD`, years `0001..=9999`)
/// with no time of day or timezone offset.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct CivilDay(NaiveDate);

impl CivilDay {
    /// Construct a civil day if `year` is in `0001..=9999` and `(year, month, day)` is valid.
    pub fn from_ymd_opt(year: i32, month: u32, day: u32) -> Option<Self> {
        if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
            return None;
        }
        NaiveDate::from_ymd_opt(year, month, day).map(Self)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn from_naive(date: NaiveDate) -> Result<Self, &'static str> {
        if !(MIN_YEAR..=MAX_YEAR).contains(&date.year()) {
            return Err("CivilDay year must be in 0001..=9999");
        }
        Ok(Self(date))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn as_naive(self) -> NaiveDate {
        self.0
    }

    pub fn year(self) -> i32 {
        self.0.year()
    }

    pub fn month(self) -> u32 {
        self.0.month()
    }

    pub fn day(self) -> u32 {
        self.0.day()
    }

    /// Shift by signed `days`, returning `None` on overflow or outside `0001..=9999`.
    pub fn add_days(self, days: i64) -> Option<Self> {
        let delta = TimeDelta::try_days(days)?;
        let next = self.0.checked_add_signed(delta)?;
        if !(MIN_YEAR..=MAX_YEAR).contains(&next.year()) {
            return None;
        }
        Some(Self(next))
    }

    /// Signed whole days elapsed from `other` to `self` (`self - other`).
    pub fn days_since(self, other: Self) -> i64 {
        self.0.signed_duration_since(other.0).num_days()
    }

    /// Canonical ISO-8601 `YYYY-MM-DD` string.
    pub fn iso(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for CivilDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02}",
            self.year(),
            self.month(),
            self.day()
        )
    }
}

fn parse_ascii_digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut acc: u32 = 0;
    for &b in bytes {
        acc = acc.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(acc)
}

impl FromStr for CivilDay {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let b = s.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return Err("CivilDay must be strict YYYY-MM-DD");
        }
        let year =
            parse_ascii_digits(&b[0..4]).ok_or("CivilDay year must be 4 ASCII digits")? as i32;
        let month = parse_ascii_digits(&b[5..7]).ok_or("CivilDay month must be 2 ASCII digits")?;
        let day = parse_ascii_digits(&b[8..10]).ok_or("CivilDay day must be 2 ASCII digits")?;
        let parsed = Self::from_ymd_opt(year, month, day).ok_or("Invalid CivilDay date")?;
        if parsed.iso() != s {
            return Err("CivilDay must round-trip strictly as YYYY-MM-DD");
        }
        Ok(parsed)
    }
}

impl Serialize for CivilDay {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for CivilDay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(de::Error::custom)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl schemars::JsonSchema for CivilDay {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "CivilDay".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "format": "date"
        })
    }
}

/// A UTC point in time at exact microsecond precision (`YYYY-MM-DDTHH:MM:SS.ffffffZ`,
/// years `0001..=9999`), matching PostgreSQL `timestamptz`.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct Instant(DateTime<Utc>);

impl Instant {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn from_utc(dt: DateTime<Utc>) -> Result<Self, &'static str> {
        if !(MIN_YEAR..=MAX_YEAR).contains(&dt.year()) {
            return Err("Instant year must be in 0001..=9999");
        }
        let ns = dt.nanosecond();
        if ns >= 1_000_000_000 {
            return Err("Instant rejects leap seconds");
        }
        if !ns.is_multiple_of(1_000) {
            return Err("Instant requires microsecond precision");
        }
        Ok(Self(dt))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn as_utc(self) -> DateTime<Utc> {
        self.0
    }
}

impl fmt::Display for Instant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
            self.0.year(),
            self.0.month(),
            self.0.day(),
            self.0.hour(),
            self.0.minute(),
            self.0.second(),
            self.0.nanosecond() / 1_000,
        )
    }
}

impl FromStr for Instant {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let b = s.as_bytes();
        if b.len() != 27
            || b[4] != b'-'
            || b[7] != b'-'
            || b[10] != b'T'
            || b[13] != b':'
            || b[16] != b':'
            || b[19] != b'.'
            || b[26] != b'Z'
        {
            return Err("Instant must be strict YYYY-MM-DDTHH:MM:SS.ffffffZ");
        }
        let day: CivilDay = s[0..10].parse()?;
        let hour = parse_ascii_digits(&b[11..13]).ok_or("Instant hour must be 2 ASCII digits")?;
        let min = parse_ascii_digits(&b[14..16]).ok_or("Instant minute must be 2 ASCII digits")?;
        let sec = parse_ascii_digits(&b[17..19]).ok_or("Instant second must be 2 ASCII digits")?;
        let micros =
            parse_ascii_digits(&b[20..26]).ok_or("Instant fraction must be 6 ASCII digits")?;
        if hour > 23 || min > 59 || sec > 59 || micros > 999_999 {
            return Err("Invalid Instant time component");
        }
        let time =
            NaiveTime::from_hms_micro_opt(hour, min, sec, micros).ok_or("Invalid Instant time")?;
        let dt = day.0.and_time(time).and_utc();
        let instant = Self(dt);
        if instant.to_string() != s {
            return Err("Instant must round-trip strictly as YYYY-MM-DDTHH:MM:SS.ffffffZ");
        }
        Ok(instant)
    }
}

impl Serialize for Instant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Instant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(de::Error::custom)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl schemars::JsonSchema for Instant {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Instant".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "format": "date-time"
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_day_strict_parse_serde_and_arithmetic() {
        let day: CivilDay = "2024-02-29".parse().unwrap();
        assert_eq!(day.year(), 2024);
        assert_eq!(day.month(), 2);
        assert_eq!(day.day(), 29);
        assert_eq!(day.iso(), "2024-02-29");
        assert_eq!(day.add_days(1), CivilDay::from_ymd_opt(2024, 3, 1));
        assert_eq!(day.add_days(-1), CivilDay::from_ymd_opt(2024, 2, 28));
        assert_eq!(
            CivilDay::from_ymd_opt(2024, 3, 1).unwrap().days_since(day),
            1
        );
        assert_eq!(
            day.days_since(CivilDay::from_ymd_opt(2024, 3, 1).unwrap()),
            -1
        );

        // Pre-1970 and range boundaries
        let min: CivilDay = "0001-01-01".parse().unwrap();
        let max: CivilDay = "9999-12-31".parse().unwrap();
        assert_eq!(min.add_days(-1), None);
        assert_eq!(max.add_days(1), None);
        assert_eq!(CivilDay::from_ymd_opt(0, 1, 1), None);
        assert_eq!(CivilDay::from_ymd_opt(10000, 1, 1), None);
        let pre_epoch: CivilDay = "1969-12-31".parse().unwrap();
        assert_eq!(
            CivilDay::from_ymd_opt(1970, 1, 1)
                .unwrap()
                .days_since(pre_epoch),
            1
        );

        // Strict serde round trip
        let json = serde_json::to_string(&day).unwrap();
        assert_eq!(json, "\"2024-02-29\"");
        assert_eq!(serde_json::from_str::<CivilDay>(&json).unwrap(), day);

        // Reject malformed / invalid / out-of-range inputs
        for bad in [
            "0000-01-01",
            "10000-01-01",
            "-0001-01-01",
            "2023-02-29",
            "2024-2-29",
            "2024-02-9",
            "2024/02/29",
            "2024-02-29T00:00:00.000000Z",
            " 2024-02-29",
            "2024-02-29 ",
            "infinity",
            "-infinity",
        ] {
            assert!(bad.parse::<CivilDay>().is_err(), "should reject {bad}");
            assert!(
                serde_json::from_str::<CivilDay>(&format!("\"{bad}\"")).is_err(),
                "serde should reject {bad}"
            );
        }
    }

    #[test]
    fn instant_strict_parse_and_serde_reject_offsets_leaps_and_precision_drift() {
        let inst: Instant = "2026-07-04T04:59:59.123456Z".parse().unwrap();
        assert_eq!(inst.to_string(), "2026-07-04T04:59:59.123456Z");
        let json = serde_json::to_string(&inst).unwrap();
        assert_eq!(json, "\"2026-07-04T04:59:59.123456Z\"");
        assert_eq!(serde_json::from_str::<Instant>(&json).unwrap(), inst);

        // Pre-1970 instant (negative epoch)
        let pre: Instant = "1969-12-31T23:59:59.500000Z".parse().unwrap();
        assert_eq!(pre.to_string(), "1969-12-31T23:59:59.500000Z");

        for bad in [
            // Missing or wrong fractional precision
            "2026-07-04T04:59:59Z",
            "2026-07-04T04:59:59.123Z",
            "2026-07-04T04:59:59.1234567Z",
            "2026-07-04T04:59:59.123456789Z",
            // Non-Z offsets / lowercase markers / space separator
            "2026-07-04T04:59:59.123456+00:00",
            "2026-07-04T04:59:59.123456-05:00",
            "2026-07-04t04:59:59.123456Z",
            "2026-07-04T04:59:59.123456z",
            "2026-07-04 04:59:59.123456Z",
            // Leap second & invalid date/time
            "2016-12-31T23:59:60.000000Z",
            "2023-02-29T12:00:00.000000Z",
            "2026-07-04T24:00:00.000000Z",
            "0000-01-01T00:00:00.000000Z",
            // Infinities / garbage
            "infinity",
            "-infinity",
            "2026-07-04",
        ] {
            assert!(bad.parse::<Instant>().is_err(), "should reject {bad}");
            assert!(
                serde_json::from_str::<Instant>(&format!("\"{bad}\"")).is_err(),
                "serde should reject {bad}"
            );
        }
    }
}
