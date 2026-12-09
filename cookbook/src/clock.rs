//! Wall-clock time: the current instant, RFC 3339 text for reports and
//! catalogs, the compact form run ids start with, and HTTP dates from
//! `Retry-After`.
//!
//! The clock is `web_time`, so the same code reads `Date.now()` in a browser
//! and the system clock natively. Civil-date arithmetic is the proleptic
//! Gregorian calendar in UTC; nothing here needs time zones.

use std::fmt;

/// A UTC instant with microsecond precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp {
    micros: i64,
}

const MICROS_PER_SECOND: i64 = 1_000_000;
const SECONDS_PER_DAY: i64 = 86_400;

impl Timestamp {
    pub fn now() -> Self {
        let since_epoch = |d: std::time::Duration| i64::try_from(d.as_micros()).unwrap_or(i64::MAX);
        let micros = match web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH) {
            Ok(after) => since_epoch(after),
            Err(before) => -since_epoch(before.duration()),
        };
        Self { micros }
    }

    pub const fn from_millisecond(millis: i64) -> Self {
        Self {
            micros: millis.saturating_mul(1_000),
        }
    }

    pub const fn as_millisecond(self) -> i64 {
        self.micros.div_euclid(1_000)
    }

    pub const fn as_microsecond(self) -> i64 {
        self.micros
    }

    /// `20261209T171541Z`: the basic ISO 8601 form, to the second.
    pub fn compact(self) -> String {
        let c = Civil::of(self);
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            c.year, c.month, c.day, c.hour, c.minute, c.second
        )
    }

    /// Parse an HTTP date as sent in `Retry-After`: the IMF-fixdate
    /// `Sun, 06 Nov 1994 08:49:37 GMT`, also with the weekday omitted, a
    /// one-digit day, or a numeric `+hhmm` / `-hhmm` offset.
    pub fn parse_http_date(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace().peekable();
        if words.peek().is_some_and(|w| w.ends_with(',')) {
            words.next();
        }
        let day: u32 = words.next()?.parse().ok()?;
        let month = MONTHS
            .iter()
            .position(|m| words.peek().is_some_and(|w| w.eq_ignore_ascii_case(m)))?;
        words.next();
        let year: i64 = words.next()?.parse().ok()?;
        let mut clock = words.next()?.split(':');
        let mut field = |max: u32| clock.next()?.parse::<u32>().ok().filter(|v| *v <= max);
        let (hour, minute, second) = (field(23)?, field(59)?, field(60)?);
        let offset_seconds = match words.next()? {
            "GMT" | "UTC" | "UT" | "Z" => 0,
            zone => parse_offset(zone)?,
        };
        if words.next().is_some() || !(1..=days_in_month(year, month as u32 + 1)).contains(&day) {
            return None;
        }
        let days = days_from_civil(year, month as u32 + 1, day);
        let seconds = days * SECONDS_PER_DAY
            + i64::from(hour) * 3_600
            + i64::from(minute) * 60
            + i64::from(second)
            - offset_seconds;
        Some(Self {
            micros: seconds.checked_mul(MICROS_PER_SECOND)?,
        })
    }

    /// The IMF-fixdate form of this instant, as an HTTP server would send it.
    #[cfg(test)]
    pub(crate) fn http_date(self) -> String {
        const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
        let c = Civil::of(self);
        let weekday = WEEKDAYS[self
            .micros
            .div_euclid(MICROS_PER_SECOND * SECONDS_PER_DAY)
            .rem_euclid(7) as usize];
        format!(
            "{weekday}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
            c.day,
            MONTHS[c.month as usize - 1],
            c.year,
            c.hour,
            c.minute,
            c.second
        )
    }
}

/// RFC 3339 in UTC with milliseconds, e.g. `2026-12-09T17:15:41.123Z`. Fixed
/// width, so the strings sort in time order.
impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let c = Civil::of(*self);
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            c.year, c.month, c.day, c.hour, c.minute, c.second, c.millisecond
        )
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

struct Civil {
    year: i64,
    month: u32,
    day: u32,
    hour: i64,
    minute: i64,
    second: i64,
    millisecond: i64,
}

impl Civil {
    fn of(t: Timestamp) -> Self {
        let seconds = t.micros.div_euclid(MICROS_PER_SECOND);
        let millisecond = t.micros.rem_euclid(MICROS_PER_SECOND) / 1_000;
        let (days, second_of_day) = (
            seconds.div_euclid(SECONDS_PER_DAY),
            seconds.rem_euclid(SECONDS_PER_DAY),
        );
        let (year, month, day) = civil_from_days(days);
        Self {
            year,
            month,
            day,
            hour: second_of_day / 3_600,
            minute: second_of_day % 3_600 / 60,
            second: second_of_day % 60,
            millisecond,
        }
    }
}

/// `+hhmm` / `-hhmm` as seconds east of UTC.
fn parse_offset(zone: &str) -> Option<i64> {
    let (sign, digits) = match zone.as_bytes().first()? {
        b'+' => (1, &zone[1..]),
        b'-' => (-1, &zone[1..]),
        _ => return None,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i64 = digits[..2].parse().ok()?;
    let minutes: i64 = digits[2..].parse().ok()?;
    (minutes < 60).then_some(sign * (hours * 3_600 + minutes * 60))
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The civil date of a day count since 1970-01-01 (inverse of [`days_from_civil`]).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_rfc3339_and_compact() {
        let t = Timestamp::from_millisecond(1_765_300_541_123);
        assert_eq!(t.to_string(), "2025-12-09T17:15:41.123Z");
        assert_eq!(t.compact(), "20251209T171541Z");
        assert_eq!(
            Timestamp::from_millisecond(0).to_string(),
            "1970-01-01T00:00:00.000Z"
        );
        assert_eq!(
            Timestamp::from_millisecond(951_782_400_000).to_string(),
            "2000-02-29T00:00:00.000Z"
        );
        assert_eq!(
            Timestamp::from_millisecond(-1).to_string(),
            "1969-12-31T23:59:59.999Z"
        );
    }

    #[test]
    fn civil_days_round_trip() {
        for days in (-800_000..800_000).step_by(997) {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
    }

    #[test]
    fn parses_http_dates() {
        let rfc = Timestamp::from_millisecond(784_111_777_000);
        for text in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "06 Nov 1994 08:49:37 GMT",
            "Sun, 6 Nov 1994 08:49:37 UTC",
            "Sun, 06 Nov 1994 03:49:37 -0500",
        ] {
            assert_eq!(Timestamp::parse_http_date(text), Some(rfc), "{text}");
        }
        assert_eq!(rfc.http_date(), "Sun, 06 Nov 1994 08:49:37 GMT");
        for bad in [
            "",
            "soon",
            "Sun, 31 Feb 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:49:37 PST",
            "Sun, 06 Nov 1994 08:49:37 GMT extra",
        ] {
            assert_eq!(Timestamp::parse_http_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn now_is_after_2025() {
        assert!(Timestamp::now() > Timestamp::from_millisecond(1_735_689_600_000));
    }
}
