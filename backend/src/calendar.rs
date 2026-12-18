//! Time that is not a fixed number of seconds: durations with months and years, and cron
//! expressions. Everything is worked out in UTC.

use chrono::{DateTime, Datelike, Duration, Months, NaiveDate, SecondsFormat, TimeZone, Timelike, Utc};
use serde_json::{Value, json};

/// A moment in the form of `db::now()`.
pub fn stamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn moment(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc))
}

/// A length of time: so many calendar months, then so many seconds. `P1M` from 31 January ends on
/// the last day of February.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub months: u32,
    pub seconds: f64,
}

impl Span {
    pub fn seconds(seconds: f64) -> Span {
        Span { months: 0, seconds }
    }

    /// A number of seconds, `90s`, `10m`, `2h`, `3d`, `1w`, or ISO 8601: `PT10M`, `P1D`, `P1M`, `P1Y2M3DT4H`.
    pub fn parse(v: &Value) -> Option<Span> {
        match v {
            Value::String(s) if s.trim().starts_with(['P', 'p']) => Span::parse_iso(s.trim()),
            other => crate::model::parse_duration_seconds(other).map(Span::seconds),
        }
    }

    /// ISO 8601 durations as BPMN writes them. Before the `T`, `M` is months; after it, minutes.
    pub fn parse_iso(iso: &str) -> Option<Span> {
        let rest = iso.strip_prefix(['P', 'p'])?;
        let (mut months, mut seconds, mut number, mut in_time, mut parts) = (0.0, 0.0, String::new(), false, 0);
        for c in rest.chars() {
            match c.to_ascii_uppercase() {
                'T' if number.is_empty() => in_time = true,
                c if c.is_ascii_digit() || c == '.' => number.push(c),
                unit => {
                    let n: f64 = number.parse().ok()?;
                    number.clear();
                    parts += 1;
                    match (unit, in_time) {
                        ('Y', false) => months += n * 12.0,
                        ('M', false) => months += n,
                        ('W', false) => seconds += n * 604800.0,
                        ('D', false) => seconds += n * 86400.0,
                        ('H', true) => seconds += n * 3600.0,
                        ('M', true) => seconds += n * 60.0,
                        ('S', true) => seconds += n,
                        _ => return None,
                    }
                }
            }
        }
        // Half a month has no length.
        (number.is_empty() && parts > 0 && months.fract() == 0.0 && months <= 12000.0)
            .then_some(Span { months: months as u32, seconds })
    }

    pub fn is_positive(&self) -> bool {
        self.months > 0 || self.seconds > 0.0
    }

    /// The moment this long after `from`: the months first, then the seconds.
    pub fn after(&self, from: DateTime<Utc>) -> DateTime<Utc> {
        let moved = from.checked_add_months(Months::new(self.months)).unwrap_or(from);
        moved + Duration::milliseconds((self.seconds * 1000.0) as i64)
    }

    /// A plain number of seconds when there are no months (the form older stores hold).
    pub fn to_json(&self) -> Value {
        if self.months == 0 { json!(self.seconds) } else { json!({ "months": self.months, "seconds": self.seconds }) }
    }

    pub fn from_json(v: &Value) -> Option<Span> {
        match v {
            Value::Number(n) => n.as_f64().map(Span::seconds),
            Value::Object(m) => Some(Span {
                months: m.get("months")?.as_u64()? as u32,
                seconds: m.get("seconds").and_then(Value::as_f64).unwrap_or(0.0),
            }),
            _ => None,
        }
    }
}

/// What a repeating timer repeats by: a length of time, or the moments a cron expression names.
#[derive(Debug, Clone, PartialEq)]
pub enum Every {
    Span(Span),
    Cron(Cron),
}

impl Every {
    /// The next moment after `t`.
    pub fn next(&self, t: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Every::Span(span) => Some(span.after(t)),
            Every::Cron(cron) => cron.next_after(t),
        }
    }

    /// The first moment for a timer that starts to count now.
    pub fn first(&self) -> Option<String> {
        self.next(crate::db::clock()).map(stamp)
    }

    /// One step after `due`; when that has already passed (the server was down), one step from now.
    pub fn after_due(&self, due: &str) -> Option<String> {
        let now = crate::db::clock();
        match moment(due).and_then(|t| self.next(t)) {
            Some(next) if next > now => Some(stamp(next)),
            _ => self.next(now).map(stamp),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Every::Span(span) => span.to_json(),
            Every::Cron(cron) => json!({ "cron": cron.text }),
        }
    }

    pub fn from_json(v: &Value) -> Option<Every> {
        match v.get("cron").and_then(Value::as_str) {
            Some(text) => Cron::parse(text).ok().map(Every::Cron),
            None => Span::from_json(v).map(Every::Span),
        }
    }
}

/// A cron expression.
///
/// Five fields (`minute hour day-of-month month day-of-week`, as crontab writes them), six (with
/// seconds in front, as Spring and Camunda 8 write them) or seven (with a year at the end, as
/// Quartz writes them). A field is `*`, `?`, a value, a list `1,15`, a range `1-5`, or steps
/// `*/10`, `5/15`, `10-40/5`. Months and days may be named (`JAN`, `MON`). Days of the week count
/// from Sunday = 0 (7 is Sunday too). `L` as day of the month is its last day. When both the day
/// of the month and the day of the week are given, either is enough, as in crontab.
/// `@yearly`, `@monthly`, `@weekly`, `@daily`, `@midnight` and `@hourly` are understood.
#[derive(Debug, Clone)]
pub struct Cron {
    pub text: String,
    seconds: u64,
    minutes: u64,
    hours: u64,
    days: u64,
    /// The forms of the day of the month a set of numbers cannot say: `L`, `L-2`, `15W`, `LW`.
    day_rules: Vec<DayRule>,
    months: u64,
    weekdays: u64,
    /// `FRI#3` (the third Friday of the month) and `FRIL` (the last one).
    weekday_rules: Vec<WeekdayRule>,
    any_day: bool,
    any_weekday: bool,
    /// Empty: every year.
    years: Vec<(i32, i32, i32)>,
}

impl PartialEq for Cron {
    fn eq(&self, other: &Cron) -> bool {
        self.text == other.text
    }
}

#[derive(Debug, Clone, Copy)]
enum DayRule {
    /// So many days before the last day of the month (`L` is 0).
    Last(u32),
    /// The working day (Monday to Friday) of the same month nearest to this day.
    NearestWeekday(u32),
    /// The last working day of the month.
    LastWeekday,
}

#[derive(Debug, Clone, Copy)]
enum WeekdayRule {
    /// The n-th such weekday of the month; weekdays count from Sunday = 0.
    Nth(u32, u32),
    Last(u32),
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 { NaiveDate::from_ymd_opt(year + 1, 1, 1) } else { NaiveDate::from_ymd_opt(year, month + 1, 1) };
    next.and_then(|d| d.pred_opt()).map(|d| d.day()).unwrap_or(28)
}

/// The working day nearest to `day` without leaving the month; `None` when the month has no such day.
fn nearest_weekday(year: i32, month: u32, day: u32) -> Option<u32> {
    let length = days_in_month(year, month);
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    Some(match date.weekday().num_days_from_sunday() {
        6 if day > 1 => day - 1,
        6 => day + 2,
        0 if day < length => day + 1,
        0 => day - 2,
        _ => day,
    })
}

impl DayRule {
    fn parse(text: &str) -> Option<Result<DayRule, String>> {
        let upper = text.to_ascii_uppercase();
        if upper == "L" {
            return Some(Ok(DayRule::Last(0)));
        }
        if upper == "LW" || upper == "WL" {
            return Some(Ok(DayRule::LastWeekday));
        }
        if let Some(back) = upper.strip_prefix("L-") {
            return Some(match back.parse::<u32>() {
                Ok(n) if n <= 30 => Ok(DayRule::Last(n)),
                _ => Err(format!("'{text}' is not so many days before the last one")),
            });
        }
        let day = upper.strip_suffix('W')?;
        Some(match day.parse::<u32>() {
            Ok(n) if (1..=31).contains(&n) => Ok(DayRule::NearestWeekday(n)),
            _ => Err(format!("'{text}' is not a working day nearest to a day of the month")),
        })
    }

    fn matches(self, day: NaiveDate) -> bool {
        let length = days_in_month(day.year(), day.month());
        match self {
            DayRule::Last(back) => day.day() + back == length,
            DayRule::NearestWeekday(n) => nearest_weekday(day.year(), day.month(), n) == Some(day.day()),
            DayRule::LastWeekday => nearest_weekday(day.year(), day.month(), length) == Some(day.day()),
        }
    }
}

impl WeekdayRule {
    fn parse(text: &str) -> Option<Result<WeekdayRule, String>> {
        let weekday = |t: &str| named(t, &DAY_NAMES, 0).filter(|d| *d <= 7).map(|d| d % 7);
        if let Some((day, nth)) = text.split_once('#') {
            return Some(match (weekday(day), nth.parse::<u32>()) {
                (Some(d), Ok(n)) if (1..=5).contains(&n) => Ok(WeekdayRule::Nth(d, n)),
                _ => Err(format!("'{text}' is not a weekday and which one of the month (FRI#3)")),
            });
        }
        let day = text.strip_suffix(['L', 'l']).filter(|d| !d.is_empty())?;
        Some(weekday(day).map(WeekdayRule::Last).ok_or_else(|| format!("'{text}' is not the last of a weekday (FRIL)")))
    }

    fn matches(self, day: NaiveDate) -> bool {
        let weekday = day.weekday().num_days_from_sunday();
        match self {
            WeekdayRule::Nth(d, n) => weekday == d && (day.day() - 1) / 7 + 1 == n,
            WeekdayRule::Last(d) => weekday == d && day.day() + 7 > days_in_month(day.year(), day.month()),
        }
    }
}

/// Takes the special forms out of a field; what is left is a plain list (or nothing).
fn special<T>(text: &str, parse: impl Fn(&str) -> Option<Result<T, String>>) -> Result<(Vec<T>, String), String> {
    let mut rules = Vec::new();
    let mut plain = Vec::new();
    for piece in text.split(',') {
        match parse(piece) {
            Some(rule) => rules.push(rule?),
            None => plain.push(piece),
        }
    }
    Ok((rules, plain.join(",")))
}

const MONTH_NAMES: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
const DAY_NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

fn named(text: &str, names: &[&str], first: u32) -> Option<u32> {
    let upper = text.to_ascii_uppercase();
    match names.iter().position(|n| *n == upper) {
        Some(i) => Some(i as u32 + first),
        None => text.parse().ok(),
    }
}

/// One part of a field as (from, to, step).
fn part(text: &str, names: &[&str], first: u32, min: u32, max: u32) -> Result<(u32, u32, u32), String> {
    let (range, step) = match text.split_once('/') {
        Some((range, step)) => {
            let step: u32 = step.parse().map_err(|_| format!("'{step}' is not a step"))?;
            if step == 0 {
                return Err("a step of 0 never comes".into());
            }
            (range, Some(step))
        }
        None => (text, None),
    };
    let value = |t: &str| named(t, names, first).ok_or_else(|| format!("'{t}' is not understood"));
    let (from, to) = match range {
        "*" | "?" => (min, max),
        _ => match range.split_once('-') {
            Some((a, b)) => (value(a)?, value(b)?),
            // `5/15`: from 5 on, every 15.
            None if step.is_some() => (value(range)?, max),
            None => {
                let v = value(range)?;
                (v, v)
            }
        },
    };
    if from < min || to > max || from > to {
        return Err(format!("'{text}' is outside {min}-{max}"));
    }
    Ok((from, to, step.unwrap_or(1)))
}

fn field(text: &str, names: &[&str], first: u32, min: u32, max: u32) -> Result<u64, String> {
    let mut mask = 0u64;
    for piece in text.split(',') {
        let (from, to, step) = part(piece, names, first, min, max)?;
        let mut v = from;
        while v <= to {
            mask |= 1 << v;
            v += step;
        }
    }
    Ok(mask)
}

impl Cron {
    /// Whether a timer text is meant as a cron expression rather than a duration or a repetition.
    pub fn looks_like(text: &str) -> bool {
        let text = text.trim();
        text.starts_with('@') || (5..=7).contains(&text.split_whitespace().count())
    }

    pub fn parse(text: &str) -> Result<Cron, String> {
        let written = text.trim();
        let expanded = match written.to_ascii_lowercase().as_str() {
            "@yearly" | "@annually" => "0 0 0 1 1 *",
            "@monthly" => "0 0 0 1 * *",
            "@weekly" => "0 0 0 * * 0",
            "@daily" | "@midnight" => "0 0 0 * * *",
            "@hourly" => "0 0 * * * *",
            _ => written,
        };
        let fields: Vec<&str> = expanded.split_whitespace().collect();
        let (second, rest, year) = match fields.len() {
            5 => ("0", &fields[..], None),
            6 => (fields[0], &fields[1..], None),
            7 => (fields[0], &fields[1..6], Some(fields[6])),
            n => return Err(format!("a cron expression has 5, 6 or 7 fields, this one has {n}")),
        };
        let wrap = |what: &str, r: Result<u64, String>| r.map_err(|e| format!("{what}: {e}"));
        let (day_rules, plain_days) = special(rest[2], DayRule::parse).map_err(|e| format!("day of the month: {e}"))?;
        let (weekday_rules, plain_weekdays) =
            special(rest[4], WeekdayRule::parse).map_err(|e| format!("day of the week: {e}"))?;
        let mut weekdays =
            if plain_weekdays.is_empty() { 0 } else { wrap("day of the week", field(&plain_weekdays, &DAY_NAMES, 0, 0, 7))? };
        if weekdays & (1 << 7) != 0 {
            weekdays = (weekdays | 1) & 0x7f;
        }
        let mut years = Vec::new();
        if let Some(year) = year.filter(|y| *y != "*" && *y != "?") {
            for piece in year.split(',') {
                let (from, to, step) = part(piece, &[], 0, 1970, 2999).map_err(|e| format!("year: {e}"))?;
                years.push((from as i32, to as i32, step as i32));
            }
        }
        Ok(Cron {
            text: written.to_string(),
            seconds: wrap("second", field(second, &[], 0, 0, 59))?,
            minutes: wrap("minute", field(rest[0], &[], 0, 0, 59))?,
            hours: wrap("hour", field(rest[1], &[], 0, 0, 23))?,
            days: if plain_days.is_empty() { 0 } else { wrap("day of the month", field(&plain_days, &[], 0, 1, 31))? },
            day_rules,
            months: wrap("month", field(rest[3], &MONTH_NAMES, 1, 1, 12))?,
            weekdays,
            weekday_rules,
            any_day: matches!(rest[2], "*" | "?"),
            any_weekday: matches!(rest[4], "*" | "?"),
            years,
        })
    }

    fn day_matches(&self, day: NaiveDate) -> bool {
        if !self.years.is_empty()
            && !self.years.iter().any(|(a, b, s)| (*a..=*b).contains(&day.year()) && (day.year() - a) % s == 0)
        {
            return false;
        }
        if self.months & (1 << day.month()) == 0 {
            return false;
        }
        let by_day = self.days & (1 << day.day()) != 0 || self.day_rules.iter().any(|r| r.matches(day));
        let by_weekday =
            self.weekdays & (1 << day.weekday().num_days_from_sunday()) != 0 || self.weekday_rules.iter().any(|r| r.matches(day));
        match (self.any_day, self.any_weekday) {
            (true, true) => true,
            (false, true) => by_day,
            (true, false) => by_weekday,
            (false, false) => by_day || by_weekday,
        }
    }

    /// The first moment of the day at or after `from` (seconds since midnight) the time fields name.
    fn time_in_day(&self, from: u32) -> Option<u32> {
        for h in (from / 3600)..24 {
            if self.hours & (1 << h) == 0 {
                continue;
            }
            for m in 0..60 {
                if self.minutes & (1 << m) == 0 || h * 3600 + m * 60 + 59 < from {
                    continue;
                }
                for s in 0..60 {
                    let at = h * 3600 + m * 60 + s;
                    if self.seconds & (1 << s) != 0 && at >= from {
                        return Some(at);
                    }
                }
            }
        }
        None
    }

    /// The first moment after `t` the expression names. `None` when there is none within eight years.
    pub fn next_after(&self, t: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut day = t.date_naive();
        let mut from = t.time().num_seconds_from_midnight() + 1;
        for _ in 0..(366 * 8) {
            if from < 86400
                && self.day_matches(day)
                && let Some(at) = self.time_in_day(from)
            {
                let time = day.and_hms_opt(at / 3600, at / 60 % 60, at % 60)?;
                return Some(Utc.from_utc_datetime(&time));
            }
            day = day.succ_opt()?;
            from = 0;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        moment(text).unwrap()
    }

    fn next(cron: &str, after: &str) -> String {
        stamp(Cron::parse(cron).unwrap().next_after(at(after)).unwrap())
    }

    #[test]
    fn spans_with_months_and_years() {
        assert_eq!(Span::parse(&json!("PT10M")), Some(Span::seconds(600.0)));
        assert_eq!(Span::parse(&json!("P1M")), Some(Span { months: 1, seconds: 0.0 }));
        assert_eq!(
            Span::parse(&json!("P1Y2M3DT4H5M6S")),
            Some(Span { months: 14, seconds: 3.0 * 86400.0 + 4.0 * 3600.0 + 306.0 })
        );
        assert_eq!(Span::parse(&json!("10m")), Some(Span::seconds(600.0)));
        assert_eq!(Span::parse(&json!(90)), Some(Span::seconds(90.0)));
        for bad in ["P", "P0.5M", "PT1Y", "P1H", "1 month"] {
            assert_eq!(Span::parse(&json!(bad)), None, "{bad}");
        }
        let month = Span { months: 1, seconds: 0.0 };
        assert_eq!(stamp(month.after(at("2026-01-31T10:00:00Z"))), "2026-02-28T10:00:00.000Z");
        assert_eq!(stamp(month.after(at("2028-01-31T10:00:00Z"))), "2028-02-29T10:00:00.000Z");
        let year = Span::parse(&json!("P1YT1H")).unwrap();
        assert_eq!(stamp(year.after(at("2026-12-02T08:30:00Z"))), "2027-12-02T09:30:00.000Z");
        assert_eq!(Span::from_json(&month.to_json()), Some(month));
        assert_eq!(Span::from_json(&json!(5.0)), Some(Span::seconds(5.0)));
    }

    #[test]
    fn cron_expressions() {
        // crontab, five fields
        assert_eq!(next("*/15 * * * *", "2026-12-02T08:07:30Z"), "2026-12-02T08:15:00.000Z");
        assert_eq!(next("0 2 * * *", "2026-12-02T08:00:00Z"), "2026-12-03T02:00:00.000Z");
        assert_eq!(next("30 9 * * MON-FRI", "2026-12-04T10:00:00Z"), "2026-12-07T09:30:00.000Z"); // Friday → Monday
        assert_eq!(next("0 0 1 * *", "2026-12-02T00:00:00Z"), "2027-01-01T00:00:00.000Z");
        assert_eq!(next("0 0 * * 7", "2026-12-02T00:00:00Z"), "2026-12-06T00:00:00.000Z"); // 7 is Sunday
        // day of the month or day of the week, whichever comes first
        assert_eq!(next("0 0 15 * FRI", "2026-12-02T00:00:00Z"), "2026-12-04T00:00:00.000Z");
        // six fields, with seconds
        assert_eq!(next("*/10 * * * * *", "2026-12-02T08:00:05Z"), "2026-12-02T08:00:10.000Z");
        assert_eq!(next("0 0 12 ? * *", "2026-12-02T12:00:00Z"), "2026-12-03T12:00:00.000Z");
        assert_eq!(next("0 0 8 L * ?", "2027-02-01T00:00:00Z"), "2027-02-28T08:00:00.000Z");
        assert_eq!(next("0 0 0 29 FEB ?", "2026-12-02T00:00:00Z"), "2028-02-29T00:00:00.000Z");
        // the working day nearest to a day, the last working day, so many days before the last
        assert_eq!(next("0 0 9 15W * ?", "2026-08-01T00:00:00Z"), "2026-08-14T09:00:00.000Z"); // the 15th is a Saturday
        assert_eq!(next("0 0 9 15W * ?", "2026-11-01T00:00:00Z"), "2026-11-16T09:00:00.000Z"); // a Sunday
        assert_eq!(next("0 0 9 15W * ?", "2026-12-01T00:00:00Z"), "2026-12-15T09:00:00.000Z"); // a Tuesday
        assert_eq!(next("0 0 9 1W * ?", "2026-07-31T10:00:00Z"), "2026-08-03T09:00:00.000Z"); // Saturday the 1st: not back into July
        assert_eq!(next("0 0 9 LW * ?", "2027-01-01T00:00:00Z"), "2027-01-29T09:00:00.000Z"); // the 31st is a Sunday
        assert_eq!(next("0 0 9 31W * ?", "2027-01-30T00:00:00Z"), "2027-03-31T09:00:00.000Z"); // February has no 31st
        assert_eq!(next("0 0 9 L-2 * ?", "2027-02-01T00:00:00Z"), "2027-02-26T09:00:00.000Z");
        assert_eq!(next("0 0 9 1,LW * ?", "2026-12-02T00:00:00Z"), "2026-12-31T09:00:00.000Z");
        // the n-th and the last of a weekday in the month
        assert_eq!(next("0 0 9 ? * FRI#3", "2026-12-02T00:00:00Z"), "2026-12-18T09:00:00.000Z");
        assert_eq!(next("0 0 9 ? * 5#3", "2026-12-19T00:00:00Z"), "2027-01-15T09:00:00.000Z");
        assert_eq!(next("0 0 9 ? * MON#5", "2026-12-02T00:00:00Z"), "2027-03-29T09:00:00.000Z"); // the next month with five Mondays
        assert_eq!(next("0 0 9 ? * FRIL", "2026-12-02T00:00:00Z"), "2026-12-25T09:00:00.000Z");
        assert_eq!(next("0 0 9 ? * 0L", "2026-12-28T00:00:00Z"), "2027-01-31T09:00:00.000Z");
        assert_eq!(next("0 9 * * MON#1,FRIL", "2026-12-08T00:00:00Z"), "2026-12-25T09:00:00.000Z");
        // seven fields, with a year
        assert_eq!(next("0 0 0 1 1 ? 2030", "2026-12-02T00:00:00Z"), "2030-01-01T00:00:00.000Z");
        assert_eq!(Cron::parse("0 0 0 1 1 ? 2020").unwrap().next_after(at("2026-12-02T00:00:00Z")), None);
        assert_eq!(next("@hourly", "2026-12-02T08:07:30Z"), "2026-12-02T09:00:00.000Z");
        assert_eq!(next("@weekly", "2026-12-02T08:07:30Z"), "2026-12-06T00:00:00.000Z");
        assert_eq!(next("5/20 * * * *", "2026-12-02T08:26:00Z"), "2026-12-02T08:45:00.000Z");
        for bad in [
            "* * * *",
            "61 * * * *",
            "* * * * MOON",
            "*/0 * * * *",
            "5-1 * * * *",
            "@sometimes",
            "0 0 32W * *",
            "0 0 * * FRI#6",
            "0 0 * * XL",
            "0 0 L-40 * *",
        ] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
        assert!(Cron::looks_like("0 2 * * *") && Cron::looks_like("@daily") && !Cron::looks_like("R3/PT10M"));
    }

    #[test]
    fn repeating_by_span_or_cron() {
        let monthly = Every::Span(Span { months: 1, seconds: 0.0 });
        assert_eq!(Every::from_json(&monthly.to_json()), Some(monthly));
        let nightly = Every::Cron(Cron::parse("0 2 * * *").unwrap());
        assert_eq!(Every::from_json(&nightly.to_json()), Some(nightly.clone()));
        // The older form of a queued timer: a number of seconds.
        assert_eq!(Every::from_json(&json!(5.0)), Some(Every::Span(Span::seconds(5.0))));
        // A due time long past does not replay what was missed.
        let next = moment(&nightly.after_due("2020-01-01T02:00:00.000Z").unwrap()).unwrap();
        assert!(next > Utc::now());
    }
}
