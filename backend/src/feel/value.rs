//! The values of FEEL: what an expression works out to, how two of them compare, and how the
//! dates, times and durations among them are read, written and reckoned with.

use std::cmp::Ordering;
use std::fmt;
use std::rc::Rc;

use serde_json::{Map, Value as Json, json};

use super::number::Number;
use super::parse::{Expr, Type};
use super::scope::Scope;
use super::temporal::DAY_NANOS;
pub use super::temporal::{Date, DateTime, Time, Zone, month_name, months_between, parse_date_time, parse_time, weekday_name};

#[derive(Clone, Debug)]
pub struct Range {
    /// `Null` for a side that is open-ended (`< 5` has no lower end).
    pub low: Value,
    pub high: Value,
    pub low_in: bool,
    pub high_in: bool,
    /// Written as a comparison without its left side (`< 5`, `= 5`) rather than with brackets.
    pub open: bool,
}

pub type Native = Rc<dyn Fn(&[Value]) -> Value>;

#[derive(Clone)]
pub enum Func {
    Builtin(&'static str),
    User {
        params: Vec<String>,
        /// The type each parameter was declared with, if any.
        types: Vec<Option<Type>>,
        body: Rc<Expr>,
        scope: Scope,
    },
    /// A function made outside FEEL (a business knowledge model, a boxed function).
    Native {
        params: Vec<String>,
        call: Native,
    },
}

impl fmt::Debug for Func {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Func::Builtin(name) => write!(f, "builtin {name}"),
            Func::User { params, .. } | Func::Native { params, .. } => write!(f, "function({})", params.join(", ")),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Num(Number),
    Str(String),
    List(Vec<Value>),
    /// A context: its entries in the order they were written.
    Ctx(Vec<(String, Value)>),
    Date(Date),
    Time(Time, Zone),
    DateTime(DateTime, Zone),
    /// A days-and-time duration, in nanoseconds.
    Days(i128),
    /// A years-and-months duration, in months.
    Months(i64),
    Range(Box<Range>),
    Func(Rc<Func>),
}

/// The result of arithmetic: a number, or null where there is none (a division by zero, a
/// result too large to write).
pub fn num(x: Option<Number>) -> Value {
    x.map(Value::Num).unwrap_or(Value::Null)
}

/// A whole number as a value.
pub fn int(n: i64) -> Value {
    Value::Num(Number::from(n))
}

impl Value {
    pub fn str(s: impl Into<String>) -> Value {
        Value::Str(s.into())
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn as_num(&self) -> Option<&Number> {
        match self {
            Value::Num(n) => Some(n),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Ctx(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The name FEEL gives the type of this value.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::List(_) => "list",
            Value::Ctx(_) => "context",
            Value::Date(_) => "date",
            Value::Time(..) => "time",
            Value::DateTime(..) => "date and time",
            Value::Days(_) => "days and time duration",
            Value::Months(_) => "years and months duration",
            Value::Range(_) => "range",
            Value::Func(_) => "function",
        }
    }

    pub fn from_json(v: &Json) -> Value {
        match v {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Bool(*b),
            Json::Number(n) => num(Number::from_json(n)),
            Json::String(s) => Value::Str(s.clone()),
            Json::Array(a) => Value::List(a.iter().map(Value::from_json).collect()),
            // Entries in the order of their names, whether or not serde_json keeps insertion
            // order in this build (a dependency of the desktop turns its `preserve_order` on).
            Json::Object(m) => {
                let mut entries: Vec<(String, Value)> = m.iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                Value::Ctx(entries)
            }
        }
    }

    /// As JSON: dates, times and durations as ISO 8601 text, a range as it is written in FEEL
    /// (`[1..5]`), a function as the text `function(a, b)`.
    pub fn to_json(&self) -> Json {
        match self {
            Value::Null => Json::Null,
            Value::Bool(b) => json!(b),
            Value::Num(n) => n.to_json(),
            Value::Str(s) => json!(s),
            Value::List(items) => Json::Array(items.iter().map(Value::to_json).collect()),
            Value::Ctx(entries) => Json::Object(entries.iter().map(|(k, v)| (k.clone(), v.to_json())).collect::<Map<_, _>>()),
            other => json!(other.to_text()),
        }
    }

    /// As text, the way `string()` gives it.
    pub fn to_text(&self) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Num(n) => n.to_text(),
            Value::Str(s) => s.clone(),
            Value::List(items) => format!("[{}]", items.iter().map(Value::quoted).collect::<Vec<_>>().join(", ")),
            Value::Ctx(entries) => {
                let inner: Vec<String> = entries.iter().map(|(k, v)| format!("{}: {}", key_text(k), v.quoted())).collect();
                format!("{{{}}}", inner.join(", "))
            }
            Value::Date(d) => d.text(),
            Value::Time(t, z) => format!("{}{}", t.text(), z.text()),
            Value::DateTime(dt, z) => format!("{}T{}{}", dt.date.text(), dt.time.text(), z.text()),
            Value::Days(n) => days_text(*n),
            Value::Months(m) => months_text(*m),
            Value::Range(r) if r.open => match (r.low.is_null(), r.high.is_null()) {
                (true, _) => format!("{} {}", if r.high_in { "<=" } else { "<" }, r.high.quoted()),
                (_, true) => format!("{} {}", if r.low_in { ">=" } else { ">" }, r.low.quoted()),
                _ => format!("= {}", r.low.quoted()),
            },
            Value::Range(r) => {
                let side = |v: &Value| if v.is_null() { String::new() } else { v.quoted() };
                format!(
                    "{}{}..{}{}",
                    if r.low_in { '[' } else { '(' },
                    side(&r.low),
                    side(&r.high),
                    if r.high_in { ']' } else { ')' }
                )
            }
            Value::Func(f) => match &**f {
                Func::Builtin(name) => format!("function {name}"),
                Func::User { params, .. } | Func::Native { params, .. } => format!("function({})", params.join(", ")),
            },
        }
    }

    /// As it would be written inside a list or a context: text in quotes.
    fn quoted(&self) -> String {
        match self {
            Value::Str(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
            other => other.to_text(),
        }
    }
}

fn key_text(key: &str) -> String {
    let plain = key.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ' ');
    if plain { key.to_string() } else { format!("\"{key}\"") }
}

// ------------------------------------------------------------ dates and times

fn days_text(nanos: i128) -> String {
    let (sign, n) = if nanos < 0 { ("-", -nanos) } else { ("", nanos) };
    let days = n / DAY_NANOS;
    let hours = n % DAY_NANOS / 3_600_000_000_000;
    let minutes = n % 3_600_000_000_000 / 60_000_000_000;
    let seconds = n % 60_000_000_000 / 1_000_000_000;
    let fraction = n % 1_000_000_000;
    let mut out = format!("{sign}P");
    if days > 0 {
        out.push_str(&format!("{days}D"));
    }
    let mut time = String::new();
    if hours > 0 {
        time.push_str(&format!("{hours}H"));
    }
    if minutes > 0 {
        time.push_str(&format!("{minutes}M"));
    }
    if fraction > 0 {
        time.push_str(&format!("{seconds}.{}S", format!("{fraction:09}").trim_end_matches('0')));
    } else if seconds > 0 {
        time.push_str(&format!("{seconds}S"));
    }
    if !time.is_empty() {
        out.push('T');
        out.push_str(&time);
    } else if days == 0 {
        out.push_str("T0S");
    }
    out
}

fn months_text(months: i64) -> String {
    let (sign, m) = if months < 0 { ("-", -months) } else { ("", months) };
    match (m / 12, m % 12) {
        (0, m) => format!("{sign}P{m}M"),
        (y, 0) => format!("{sign}P{y}Y"),
        (y, m) => format!("{sign}P{y}Y{m}M"),
    }
}

pub fn parse_date(text: &str) -> Option<Date> {
    Date::parse(text)
}

/// `P1DT2H`, `-PT0.5S`, `P1Y6M`: a days-and-time or a years-and-months duration.
pub fn parse_duration(text: &str) -> Option<Value> {
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let rest = rest.strip_prefix('P')?;
    if rest.is_empty() {
        return None;
    }
    let (date_part, time_part) = match rest.split_once('T') {
        Some((d, t)) if !t.is_empty() => (d, t),
        Some(_) => return None,
        None => (rest, ""),
    };
    let fields = |part: &str, units: &str| -> Option<Vec<(char, f64)>> {
        let (mut out, mut number, mut last) = (Vec::new(), String::new(), 0);
        for c in part.chars() {
            if c.is_ascii_digit() || c == '.' {
                number.push(c);
            } else {
                let at = units.find(c)?;
                if (at < last && !out.is_empty()) || number.is_empty() || (number.contains('.') && c != 'S') {
                    return None;
                }
                last = at + 1;
                out.push((c, number.parse().ok()?));
                number.clear();
            }
        }
        number.is_empty().then_some(out)
    };
    let date = fields(date_part, "YMD")?;
    let time = fields(time_part, "HMS")?;
    let has_months = date.iter().any(|(u, _)| matches!(u, 'Y' | 'M'));
    let has_days = date.iter().any(|(u, _)| *u == 'D') || !time.is_empty();
    let sign = if negative { -1.0 } else { 1.0 };
    match (has_months, has_days) {
        (true, false) => {
            let months: f64 = date.iter().map(|(u, n)| if *u == 'Y' { n * 12.0 } else { *n }).sum();
            Some(Value::Months((sign * months) as i64))
        }
        (false, true) => {
            let mut nanos: i128 = 0;
            for (unit, n) in date.iter().chain(&time) {
                nanos += match unit {
                    'D' => *n as i128 * DAY_NANOS,
                    'H' => *n as i128 * 3_600_000_000_000,
                    'M' => *n as i128 * 60_000_000_000,
                    _ => (*n * 1e9).round() as i128,
                };
            }
            Some(Value::Days(if negative { -nanos } else { nanos }))
        }
        _ => None,
    }
}

/// The value an `@"..."` literal stands for: a date, a time, a date and time or a duration.
pub fn parse_temporal(text: &str) -> Option<Value> {
    if text.starts_with('P') || text.starts_with("-P") {
        return parse_duration(text);
    }
    if text.split('@').next().is_some_and(|clock| clock.contains('T')) {
        return parse_date_time(text).map(|(dt, z)| Value::DateTime(dt, z));
    }
    if text.as_bytes().get(2) == Some(&b':') {
        return parse_time(text).map(|(t, z)| Value::Time(t, z));
    }
    parse_date(text).map(Value::Date)
}

/// The moment a date and time stands for, in nanoseconds on the clock of UTC, when it says
/// where it is.
fn instant(dt: &DateTime, zone: &Zone) -> Option<i128> {
    Some(dt.nanos() - zone.offset_at(dt)? as i128 * 1_000_000_000)
}

/// A time of day on the clock of UTC, when it says where it is.
fn time_instant(t: &Time, zone: &Zone) -> Option<i128> {
    Some(t.nanos() - zone.offset_today()? as i128 * 1_000_000_000)
}

/// The date and time a clock in the zone shows so many nanoseconds later.
fn later(dt: &DateTime, zone: &Zone, nanos: i128) -> Option<DateTime> {
    match zone {
        Zone::Named(_) => {
            let utc = DateTime::from_nanos(instant(dt, zone)?.checked_add(nanos)?)?;
            utc.plus_nanos(zone.offset_at_utc(&utc)? as i128 * 1_000_000_000)
        }
        _ => dt.plus_nanos(nanos),
    }
}

// ----------------------------------------------------------------- comparing

/// Whether two values are the same. `None` when they are of kinds that cannot be compared.
pub fn equal(a: &Value, b: &Value) -> Option<bool> {
    use Value::*;
    Some(match (a, b) {
        (Null, Null) => true,
        (Null, _) | (_, Null) => false,
        (Bool(x), Bool(y)) => x == y,
        (Num(x), Num(y)) => x == y,
        (Str(x), Str(y)) => x == y,
        (Date(x), Date(y)) => x == y,
        (Days(x), Days(y)) => x == y,
        (Months(x), Months(y)) => x == y,
        // Two times are the same when they are the same to the second: the standard gives a time
        // its value in whole seconds, and its test kit asks for this (0068, time_005).
        (Time(x, zx), Time(y, zy)) => {
            compare(&Time(x.whole_seconds(), zx.clone()), &Time(y.whole_seconds(), zy.clone()))? == Ordering::Equal
        }
        (DateTime(x, zx), DateTime(y, zy)) => {
            let (x, y) = (x.date.and_time(x.time.whole_seconds()), y.date.and_time(y.time.whole_seconds()));
            compare(&DateTime(x, zx.clone()), &DateTime(y, zy.clone()))? == Ordering::Equal
        }
        (List(x), List(y)) => {
            if x.len() != y.len() {
                return Some(false);
            }
            let mut unknown = false;
            for (p, q) in x.iter().zip(y) {
                match equal(p, q) {
                    Some(false) => return Some(false),
                    None => unknown = true,
                    Some(true) => {}
                }
            }
            if unknown {
                return None;
            }
            true
        }
        (Ctx(x), Ctx(y)) => {
            if x.len() != y.len() {
                return Some(false);
            }
            for (k, v) in x {
                match y.iter().find(|(key, _)| key == k) {
                    Some((_, other)) if equal(v, other) == Some(true) => {}
                    Some((_, other)) => return equal(v, other).map(|_| false),
                    None => return Some(false),
                }
            }
            true
        }
        (Range(x), Range(y)) => {
            x.open == y.open
                && x.low_in == y.low_in
                && x.high_in == y.high_in
                && equal(&x.low, &y.low) == Some(true)
                && equal(&x.high, &y.high) == Some(true)
        }
        (Func(x), Func(y)) => Rc::ptr_eq(x, y),
        _ => return None,
    })
}

/// Which of two values comes first. `None` when they cannot be put in an order.
pub fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    use Value::*;
    match (a, b) {
        (Num(x), Num(y)) => Some(x.order(y)),
        (Str(x), Str(y)) => Some(x.cmp(y)),
        (Date(x), Date(y)) => Some(x.cmp(y)),
        (Days(x), Days(y)) => Some(x.cmp(y)),
        (Months(x), Months(y)) => Some(x.cmp(y)),
        (Time(x, zx), Time(y, zy)) => match (zx, zy) {
            (Zone::Local, Zone::Local) => Some(x.cmp(y)),
            (Zone::Named(p), Zone::Named(q)) if p == q => Some(x.cmp(y)),
            _ => Some(time_instant(x, zx)?.cmp(&time_instant(y, zy)?)),
        },
        (DateTime(x, zx), DateTime(y, zy)) => match (zx, zy) {
            (Zone::Local, Zone::Local) => Some(x.cmp(y)),
            _ => Some(instant(x, zx)?.cmp(&instant(y, zy)?)),
        },
        _ => None,
    }
}

/// Whether `v` lies inside the range.
pub fn in_range(v: &Value, r: &Range) -> Option<bool> {
    if v.is_null() {
        return None;
    }
    let above = if r.low.is_null() {
        true
    } else {
        let c = compare(v, &r.low)?;
        c == Ordering::Greater || (r.low_in && c == Ordering::Equal)
    };
    let below = if r.high.is_null() {
        true
    } else {
        let c = compare(v, &r.high)?;
        c == Ordering::Less || (r.high_in && c == Ordering::Equal)
    };
    Some(above && below)
}

// ---------------------------------------------------------------- arithmetic

fn as_date_time(v: &Value) -> Option<(DateTime, Zone)> {
    match v {
        Value::Date(d) => Some((d.and_time(Time::MIN), Zone::Offset(0))),
        Value::DateTime(dt, z) => Some((*dt, z.clone())),
        _ => None,
    }
}

pub fn add(a: &Value, b: &Value) -> Value {
    use Value::*;
    match (a, b) {
        (Num(x), Num(y)) => num(x.add(y)),
        (Str(x), Str(y)) => Str(format!("{x}{y}")),
        (Days(x), Days(y)) => Days(x + y),
        (Months(x), Months(y)) => Months(x + y),
        (Date(d), Days(n)) | (Days(n), Date(d)) => {
            d.and_time(super::temporal::Time::MIN).plus_nanos(*n).map(|dt| Date(dt.date)).unwrap_or(Null)
        }
        (Date(d), Months(m)) | (Months(m), Date(d)) => d.plus_months(*m).map(Date).unwrap_or(Null),
        (DateTime(dt, z), Days(n)) | (Days(n), DateTime(dt, z)) => {
            later(dt, z, *n).map(|t| DateTime(t, z.clone())).unwrap_or(Null)
        }
        (DateTime(dt, z), Months(m)) | (Months(m), DateTime(dt, z)) => {
            dt.date.plus_months(*m).map(|d| DateTime(d.and_time(dt.time), z.clone())).unwrap_or(Null)
        }
        (Time(t, z), Days(n)) | (Days(n), Time(t, z)) => Time(super::temporal::Time::wrapping(t.nanos() + n), z.clone()),
        _ => Null,
    }
}

pub fn subtract(a: &Value, b: &Value) -> Value {
    use Value::*;
    match (a, b) {
        (Num(x), Num(y)) => num(x.sub(y)),
        (Days(x), Days(y)) => Days(x - y),
        (Months(x), Months(y)) => Months(x - y),
        (Date(x), Date(y)) => Days((x.days() - y.days()) as i128 * DAY_NANOS),
        (Date(_) | DateTime(..), Date(_) | DateTime(..)) => {
            let (Some((x, zx)), Some((y, zy))) = (as_date_time(a), as_date_time(b)) else { return Null };
            match (&zx, &zy) {
                (Zone::Local, Zone::Local) => Days(x.nanos() - y.nanos()),
                _ => match (instant(&x, &zx), instant(&y, &zy)) {
                    (Some(x), Some(y)) => Days(x - y),
                    _ => Null,
                },
            }
        }
        (Time(x, zx), Time(y, zy)) => match (zx, zy) {
            (Zone::Local, Zone::Local) => Days(x.nanos() - y.nanos()),
            (Zone::Named(p), Zone::Named(q)) if p == q => Days(x.nanos() - y.nanos()),
            _ => match (time_instant(x, zx), time_instant(y, zy)) {
                (Some(x), Some(y)) => Days(x - y),
                _ => Null,
            },
        },
        (Date(_) | DateTime(..) | Time(..), Days(n)) => add(a, &Days(-n)),
        (Date(_) | DateTime(..), Months(m)) => add(a, &Months(-m)),
        _ => Null,
    }
}

pub fn multiply(a: &Value, b: &Value) -> Value {
    use Value::*;
    match (a, b) {
        (Num(x), Num(y)) => num(x.mul(y)),
        (Days(d), Num(n)) | (Num(n), Days(d)) => {
            Number::from_i128(*d).mul(n).and_then(|product| product.round_i128()).map(Days).unwrap_or(Null)
        }
        (Months(m), Num(n)) | (Num(n), Months(m)) => {
            Number::from(*m).mul(n).and_then(|product| product.trunc_i64()).map(Months).unwrap_or(Null)
        }
        _ => Null,
    }
}

pub fn divide(a: &Value, b: &Value) -> Value {
    use Value::*;
    match (a, b) {
        (Num(x), Num(y)) => num(x.div(y)),
        (Days(d), Num(n)) => Number::from_i128(*d).div(n).and_then(|q| q.round_i128()).map(Days).unwrap_or(Null),
        (Months(m), Num(n)) => Number::from(*m).div(n).and_then(|q| q.trunc_i64()).map(Months).unwrap_or(Null),
        (Days(x), Days(y)) => num(Number::from_i128(*x).div(&Number::from_i128(*y))),
        (Months(x), Months(y)) => num(Number::from(*x).div(&Number::from(*y))),
        _ => Null,
    }
}

pub fn power(a: &Value, b: &Value) -> Value {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => num(x.pow(y)),
        _ => Value::Null,
    }
}

pub fn negate(v: &Value) -> Value {
    match v {
        Value::Num(n) => Value::Num(n.neg()),
        Value::Days(n) => Value::Days(-n),
        Value::Months(m) => Value::Months(-m),
        _ => Value::Null,
    }
}

// ---------------------------------------------------------------- properties

/// So many nanoseconds as a number of seconds.
fn seconds_value(nanos: i128) -> Value {
    num(Number::from_i128(nanos).div(&Number::from(1_000_000_000i64)))
}

fn date_property(d: Date, name: &str) -> Option<Value> {
    Some(match name {
        "year" => int(d.year()),
        "month" => int(d.month() as i64),
        "day" => int(d.day() as i64),
        "weekday" => int(d.weekday() as i64),
        _ => return None,
    })
}

fn time_property(t: Time, offset: Option<i32>, zone: &Zone, name: &str) -> Option<Value> {
    Some(match name {
        "hour" => int(t.hour() as i64),
        "minute" => int(t.minute() as i64),
        "second" => seconds_value(t.second() as i128 * 1_000_000_000 + t.nanosecond() as i128),
        "time offset" => offset.map(|s| Value::Days(s as i128 * 1_000_000_000)).unwrap_or(Value::Null),
        "timezone" => match zone {
            Zone::Named(tz) => Value::str(tz.name()),
            _ => Value::Null,
        },
        _ => return None,
    })
}

/// What `value.name` gives for a value that is not a context: the parts of a date, a time, a
/// duration or a range. `None` when the value has no such part.
pub fn property(v: &Value, name: &str) -> Option<Value> {
    match v {
        Value::Date(d) => date_property(*d, name).or_else(|| match name {
            "hour" | "minute" | "second" => Some(int(0)),
            "time offset" => Some(Value::Days(0)),
            "timezone" => Some(Value::Null),
            _ => None,
        }),
        Value::Time(t, z) => time_property(*t, z.offset_today(), z, name),
        Value::DateTime(dt, z) => date_property(dt.date, name).or_else(|| time_property(dt.time, z.offset_at(dt), z, name)),
        Value::Days(n) => {
            let sign = if *n < 0 { -1 } else { 1 };
            let n = n.abs();
            Some(match name {
                "days" => Value::Num(Number::from_i128(sign * (n / DAY_NANOS))),
                "hours" => Value::Num(Number::from_i128(sign * (n % DAY_NANOS / 3_600_000_000_000))),
                "minutes" => Value::Num(Number::from_i128(sign * (n % 3_600_000_000_000 / 60_000_000_000))),
                "seconds" => seconds_value(sign * (n % 60_000_000_000)),
                "years" | "months" => Value::Null,
                _ => return None,
            })
        }
        Value::Months(m) => Some(match name {
            "years" => int(m / 12),
            "months" => int(m % 12),
            "days" | "hours" | "minutes" | "seconds" => Value::Null,
            _ => return None,
        }),
        Value::Range(r) => Some(match name {
            "start" => r.low.clone(),
            "end" => r.high.clone(),
            "start included" => Value::Bool(r.low_in && !r.low.is_null()),
            "end included" => Value::Bool(r.high_in && !r.high.is_null()),
            _ => return None,
        }),
        _ => None,
    }
}
