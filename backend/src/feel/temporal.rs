//! Dates, times of day and time zones as FEEL has them: a calendar that reaches from the year
//! -999999999 to the year 999999999 (further than the calendar library goes), times to the
//! nanosecond, and zones given by offset (`+02:00`) or by name (`@Europe/Paris`). A zone name
//! is looked up in the IANA time-zone tables that are built in, so `@Europe/Paris` is `+01:00`
//! in winter and `+02:00` in summer wherever Tracegate runs.

use std::str::FromStr;

use chrono::{NaiveDate, Offset, TimeZone};
use chrono_tz::Tz;

pub const DAY_NANOS: i128 = 86_400_000_000_000;
const SECOND: i64 = 1_000_000_000;
const MAX_YEAR: i64 = 999_999_999;

/// A day of the (proleptic Gregorian) calendar, counted from 1970-01-01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date(i64);

fn leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn month_length(year: i64, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if leap(year) => 29,
        2 => 28,
        _ => 31,
    }
}

impl Date {
    pub fn from_ymd_opt(year: i64, month: u32, day: u32) -> Option<Date> {
        if year.abs() > MAX_YEAR || !(1..=12).contains(&month) || day < 1 || day > month_length(year, month) {
            return None;
        }
        // Days from a date of the calendar, after Howard Hinnant's `days_from_civil`.
        let (m, d) = (month as i64, day as i64);
        let y = if m <= 2 { year - 1 } else { year };
        let (era, year_of_era) = (y.div_euclid(400), y.rem_euclid(400));
        let day_of_year = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        Some(Date(era * 146_097 + day_of_era - 719_468))
    }

    fn from_days(days: i64) -> Option<Date> {
        if days.abs() > 400_000_000_000 {
            return None;
        }
        let date = Date(days);
        (date.year().abs() <= MAX_YEAR).then_some(date)
    }

    pub fn ymd(self) -> (i64, u32, u32) {
        let z = self.0 + 719_468;
        let (era, day_of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
        let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let mp = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
        (year, month as u32, day as u32)
    }

    pub fn year(self) -> i64 {
        self.ymd().0
    }

    pub fn month(self) -> u32 {
        self.ymd().1
    }

    pub fn day(self) -> u32 {
        self.ymd().2
    }

    /// Days since 1970-01-01.
    pub fn days(self) -> i64 {
        self.0
    }

    pub fn plus_days(self, days: i64) -> Option<Date> {
        Date::from_days(self.0.checked_add(days)?)
    }

    /// So many months later; the 31st becomes the last day of a shorter month.
    pub fn plus_months(self, months: i64) -> Option<Date> {
        let (year, month, day) = self.ymd();
        let total = year.checked_mul(12)?.checked_add(month as i64 - 1)?.checked_add(months)?;
        let (year, month) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
        Date::from_ymd_opt(year, month, day.min(month_length(year, month)))
    }

    /// 1 for Monday to 7 for Sunday.
    pub fn weekday(self) -> u32 {
        (self.0 + 3).rem_euclid(7) as u32 + 1
    }

    /// The day of the year, from 1.
    pub fn ordinal(self) -> u32 {
        let first = Date::from_ymd_opt(self.year(), 1, 1).map(|d| d.0).unwrap_or(self.0);
        (self.0 - first) as u32 + 1
    }

    /// The week of the year as ISO 8601 counts them: week 1 holds the year's first Thursday.
    pub fn iso_week(self) -> u32 {
        let weeks_in = |year: i64| {
            let first = Date::from_ymd_opt(year, 1, 1).map(|d| d.weekday()).unwrap_or(1);
            if first == 4 || (first == 3 && leap(year)) { 53 } else { 52 }
        };
        let week = (self.ordinal() as i64 - self.weekday() as i64 + 10) / 7;
        if week < 1 {
            weeks_in(self.year() - 1)
        } else if week > weeks_in(self.year()) as i64 {
            1
        } else {
            week as u32
        }
    }

    pub fn and_time(self, time: Time) -> DateTime {
        DateTime { date: self, time }
    }

    pub fn today() -> Date {
        DateTime::now().date
    }

    pub fn text(self) -> String {
        let (year, month, day) = self.ymd();
        if year < 0 { format!("-{:04}-{month:02}-{day:02}", -year) } else { format!("{year:04}-{month:02}-{day:02}") }
    }

    /// `2026-12-24`, `-0044-03-15`, `999999999-12-31`.
    pub fn parse(text: &str) -> Option<Date> {
        let (negative, rest) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let mut parts = rest.split('-');
        let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some()
            || y.len() < 4
            || y.len() > 9
            || m.len() != 2
            || d.len() != 2
            || (y.len() > 4 && y.starts_with('0'))
        {
            return None;
        }
        if !y.chars().chain(m.chars()).chain(d.chars()).all(|c| c.is_ascii_digit()) {
            return None;
        }
        let year: i64 = y.parse().ok()?;
        Date::from_ymd_opt(if negative { -year } else { year }, m.parse().ok()?, d.parse().ok()?)
    }
}

/// A time of day, in nanoseconds since midnight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(i64);

impl Time {
    pub const MIN: Time = Time(0);

    pub fn from_hms_nano_opt(hour: u32, minute: u32, second: u32, nano: u32) -> Option<Time> {
        (hour < 24 && minute < 60 && second < 60 && nano < SECOND as u32)
            .then(|| Time((hour as i64 * 3600 + minute as i64 * 60 + second as i64) * SECOND + nano as i64))
    }

    /// The time of day so many nanoseconds after midnight, going round the clock.
    pub fn wrapping(nanos: i128) -> Time {
        Time(nanos.rem_euclid(DAY_NANOS) as i64)
    }

    pub fn nanos(self) -> i128 {
        self.0 as i128
    }

    /// The time without what follows the whole second.
    pub fn whole_seconds(self) -> Time {
        Time(self.0 - self.0 % SECOND)
    }

    pub fn hour(self) -> u32 {
        (self.0 / (3600 * SECOND)) as u32
    }

    pub fn minute(self) -> u32 {
        (self.0 / (60 * SECOND) % 60) as u32
    }

    pub fn second(self) -> u32 {
        (self.0 / SECOND % 60) as u32
    }

    pub fn nanosecond(self) -> u32 {
        (self.0 % SECOND) as u32
    }

    pub fn text(self) -> String {
        let base = format!("{:02}:{:02}:{:02}", self.hour(), self.minute(), self.second());
        match self.nanosecond() {
            0 => base,
            nanos => format!("{base}.{}", format!("{nanos:09}").trim_end_matches('0')),
        }
    }
}

/// A date with a time of day, as a clock on some wall shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DateTime {
    pub date: Date,
    pub time: Time,
}

impl DateTime {
    pub fn date(&self) -> Date {
        self.date
    }

    pub fn time(&self) -> Time {
        self.time
    }

    /// Nanoseconds since 1970-01-01T00:00:00 on the same wall.
    pub fn nanos(&self) -> i128 {
        self.date.0 as i128 * DAY_NANOS + self.time.nanos()
    }

    pub fn from_nanos(nanos: i128) -> Option<DateTime> {
        let days = i64::try_from(nanos.div_euclid(DAY_NANOS)).ok()?;
        Some(DateTime { date: Date::from_days(days)?, time: Time::wrapping(nanos) })
    }

    pub fn plus_nanos(&self, nanos: i128) -> Option<DateTime> {
        DateTime::from_nanos(self.nanos().checked_add(nanos)?)
    }

    /// The moment it is, on the clock of UTC.
    pub fn now() -> DateTime {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        DateTime::from_nanos(since.as_nanos() as i128).unwrap_or(DateTime { date: Date(0), time: Time::MIN })
    }

    /// The same date and time for the calendar library, which the time-zone tables are read
    /// with. The rules of a zone repeat with the calendar, every 400 years: a year the library
    /// does not hold is looked up as one it does.
    fn naive(&self) -> Option<chrono::NaiveDateTime> {
        let (year, month, day) = self.date.ymd();
        let year = match year {
            y if y > 9999 => 2000 + y.rem_euclid(400),
            y if y < 1 => 1 + y.rem_euclid(400),
            y => y,
        };
        NaiveDate::from_ymd_opt(year as i32, month, day)?.and_hms_nano_opt(
            self.time.hour(),
            self.time.minute(),
            self.time.second(),
            self.time.nanosecond(),
        )
    }
}

/// Where a time is on the clock of the world: nowhere in particular (local), so many seconds
/// east of UTC, or in a named zone, whose offset depends on the date.
#[derive(Clone, Debug, PartialEq)]
pub enum Zone {
    Local,
    Offset(i32),
    Named(Tz),
}

impl Zone {
    /// Seconds east of UTC for a date and time shown on a clock in this zone. Where clocks are
    /// set back and an hour comes twice, it is the first of the two.
    pub fn offset_at(&self, wall: &DateTime) -> Option<i32> {
        match self {
            Zone::Local => None,
            Zone::Offset(seconds) => Some(*seconds),
            Zone::Named(tz) => {
                let naive = wall.naive()?;
                Some(match tz.offset_from_local_datetime(&naive) {
                    chrono::LocalResult::Single(offset) | chrono::LocalResult::Ambiguous(offset, _) => {
                        offset.fix().local_minus_utc()
                    }
                    // An hour that is skipped when clocks are set forward.
                    chrono::LocalResult::None => tz.offset_from_utc_datetime(&naive).fix().local_minus_utc(),
                })
            }
        }
    }

    /// Seconds east of UTC at a moment given on the clock of UTC.
    pub fn offset_at_utc(&self, utc: &DateTime) -> Option<i32> {
        match self {
            Zone::Named(tz) => Some(tz.offset_from_utc_datetime(&utc.naive()?).fix().local_minus_utc()),
            other => other.offset_at(utc),
        }
    }

    /// Seconds east of UTC for a time of day that has no date: a named zone is asked for today.
    pub fn offset_today(&self) -> Option<i32> {
        self.offset_at_utc(&DateTime::now())
    }

    pub fn text(&self) -> String {
        match self {
            Zone::Local => String::new(),
            Zone::Offset(0) => "Z".into(),
            Zone::Offset(seconds) => {
                let (sign, s) = if *seconds < 0 { ('-', -seconds) } else { ('+', *seconds) };
                let base = format!("{sign}{:02}:{:02}", s / 3600, s % 3600 / 60);
                if s % 60 == 0 { base } else { format!("{base}:{:02}", s % 60) }
            }
            Zone::Named(tz) => format!("@{}", tz.name()),
        }
    }

    /// What follows a time: nothing, `Z`, `+02:00`, `-05:30:15` or `@Europe/Paris`.
    pub fn parse(text: &str) -> Option<Zone> {
        if text.is_empty() {
            return Some(Zone::Local);
        }
        if text == "Z" || text == "z" {
            return Some(Zone::Offset(0));
        }
        if let Some(name) = text.strip_prefix('@') {
            return Tz::from_str(name).ok().map(Zone::Named);
        }
        let sign = match text.chars().next()? {
            '+' => 1,
            '-' => -1,
            _ => return None,
        };
        let parts: Vec<&str> = text[1..].split(':').collect();
        if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.len() != 2 || !p.chars().all(|c| c.is_ascii_digit())) {
            return None;
        }
        let (h, m): (i32, i32) = (parts[0].parse().ok()?, parts[1].parse().ok()?);
        let s: i32 = parts.get(2).map(|s| s.parse().ok()).unwrap_or(Some(0))?;
        (h <= 14 && m < 60 && s < 60 && (h < 14 || (m == 0 && s == 0))).then_some(Zone::Offset(sign * (h * 3600 + m * 60 + s)))
    }
}

/// `10:30:00`, `10:30:00.25Z`, `10:30:00+02:00`, `10:30:00@Europe/Paris`.
pub fn parse_time(text: &str) -> Option<(Time, Zone)> {
    let split = text.find(['Z', 'z', '+', '-', '@']).unwrap_or(text.len());
    let (clock, zone) = text.split_at(split);
    let zone = Zone::parse(zone)?;
    let (whole, fraction) = match clock.split_once('.') {
        Some((w, f)) => (w, f),
        None => (clock, ""),
    };
    let parts: Vec<&str> = whole.split(':').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.len() != 2 || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    if !fraction.chars().all(|c| c.is_ascii_digit()) || (clock.contains('.') && fraction.is_empty()) {
        return None;
    }
    let nanos: u32 = format!("{fraction:0<9}")[..9].parse().ok()?;
    let time = Time::from_hms_nano_opt(parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?, nanos)?;
    Some((time, zone))
}

/// `2026-12-24T10:30:00+01:00`, or a date alone, which is its midnight.
pub fn parse_date_time(text: &str) -> Option<(DateTime, Zone)> {
    match text.split_once('T') {
        Some((date, time)) => {
            let date = Date::parse(date)?;
            // 24:00:00 is the end of the day: the start of the next one.
            if let Some(rest) = time.strip_prefix("24:00:00") {
                let zone = Zone::parse(rest)?;
                return Some((date.plus_days(1)?.and_time(Time::MIN), zone));
            }
            let (time, zone) = parse_time(time)?;
            Some((date.and_time(time), zone))
        }
        None => Some((Date::parse(text)?.and_time(Time::MIN), Zone::Local)),
    }
}

/// The whole months from one date to another, as `years and months duration(from, to)` counts them.
pub fn months_between(from: Date, to: Date) -> i64 {
    let ((fy, fm, fd), (ty, tm, td)) = (from.ymd(), to.ymd());
    let mut months = (ty - fy) * 12 + tm as i64 - fm as i64;
    if months > 0 && td < fd {
        months -= 1;
    } else if months < 0 && td > fd {
        months += 1;
    }
    months
}

const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub fn weekday_name(d: Date) -> &'static str {
    WEEKDAYS[d.weekday() as usize - 1]
}

pub fn month_name(d: Date) -> &'static str {
    MONTHS[d.month() as usize - 1]
}
