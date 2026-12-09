//! The functions FEEL comes with. A call that makes no sense (a wrong number of arguments, a
//! value of the wrong kind) gives `null`.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::LazyLock;

use regex::RegexBuilder;

use super::eval::apply;
use super::number::{Number, Rounding};
use super::value::{self, Date as Day, DateTime as Moment, Func, Range, Time as Clock, Value, Zone, int, num};

/// Every function with the names of its arguments, for calls that name them. A function that
/// can be called in several ways is listed once for each.
const SIGNATURES: &[(&str, &[&str])] = &[
    ("date", &["from"]),
    ("date", &["year", "month", "day"]),
    ("time", &["from"]),
    ("time", &["hour", "minute", "second", "offset"]),
    ("date and time", &["from"]),
    ("date and time", &["date", "time"]),
    ("duration", &["from"]),
    ("years and months duration", &["from", "to"]),
    ("number", &["from", "grouping separator", "decimal separator"]),
    ("string", &["from"]),
    ("context", &["entries"]),
    ("range", &["from"]),
    ("not", &["negand"]),
    ("substring", &["string", "start position", "length"]),
    ("string length", &["string"]),
    ("upper case", &["string"]),
    ("lower case", &["string"]),
    ("substring before", &["string", "match"]),
    ("substring after", &["string", "match"]),
    ("replace", &["input", "pattern", "replacement", "flags"]),
    ("contains", &["string", "match"]),
    ("starts with", &["string", "match"]),
    ("ends with", &["string", "match"]),
    ("matches", &["input", "pattern", "flags"]),
    ("split", &["string", "delimiter"]),
    ("string join", &["list", "delimiter"]),
    ("list contains", &["list", "element"]),
    ("count", &["list"]),
    ("min", &["list"]),
    ("max", &["list"]),
    ("sum", &["list"]),
    ("mean", &["list"]),
    ("all", &["list"]),
    ("any", &["list"]),
    ("median", &["list"]),
    ("stddev", &["list"]),
    ("mode", &["list"]),
    ("product", &["list"]),
    ("sublist", &["list", "start position", "length"]),
    ("append", &["list", "item"]),
    ("concatenate", &["list"]),
    ("insert before", &["list", "position", "newItem"]),
    ("remove", &["list", "position"]),
    ("reverse", &["list"]),
    ("index of", &["list", "match"]),
    ("union", &["list"]),
    ("distinct values", &["list"]),
    ("flatten", &["list"]),
    ("sort", &["list", "precedes"]),
    ("list replace", &["list", "position", "newItem"]),
    ("list replace", &["list", "match", "newItem"]),
    ("decimal", &["n", "scale"]),
    ("floor", &["n", "scale"]),
    ("ceiling", &["n", "scale"]),
    ("round up", &["n", "scale"]),
    ("round down", &["n", "scale"]),
    ("round half up", &["n", "scale"]),
    ("round half down", &["n", "scale"]),
    ("abs", &["n"]),
    ("modulo", &["dividend", "divisor"]),
    ("sqrt", &["number"]),
    ("log", &["number"]),
    ("exp", &["number"]),
    ("odd", &["number"]),
    ("even", &["number"]),
    ("now", &[]),
    ("today", &[]),
    ("day of week", &["date"]),
    ("day of year", &["date"]),
    ("week of year", &["date"]),
    ("month of year", &["date"]),
    ("is", &["value1", "value2"]),
    ("get value", &["m", "key"]),
    ("get entries", &["m"]),
    ("context put", &["context", "key", "value"]),
    ("context put", &["context", "keys", "value"]),
    ("context merge", &["contexts"]),
    ("before", &["point1", "point2"]),
    ("before", &["point", "range"]),
    ("before", &["range", "point"]),
    ("before", &["range1", "range2"]),
    ("after", &["point1", "point2"]),
    ("after", &["point", "range"]),
    ("after", &["range", "point"]),
    ("after", &["range1", "range2"]),
    ("meets", &["range1", "range2"]),
    ("met by", &["range1", "range2"]),
    ("overlaps", &["range1", "range2"]),
    ("overlaps before", &["range1", "range2"]),
    ("overlaps after", &["range1", "range2"]),
    ("finishes", &["point", "range"]),
    ("finishes", &["range1", "range2"]),
    ("finished by", &["range", "point"]),
    ("finished by", &["range1", "range2"]),
    ("includes", &["range", "point"]),
    ("includes", &["range1", "range2"]),
    ("during", &["point", "range"]),
    ("during", &["range1", "range2"]),
    ("starts", &["point", "range"]),
    ("starts", &["range1", "range2"]),
    ("started by", &["range", "point"]),
    ("started by", &["range1", "range2"]),
    ("coincides", &["point1", "point2"]),
    ("coincides", &["range1", "range2"]),
];

/// Names of the parts of dates, times, durations and ranges that are written with a space.
pub const PROPERTY_NAMES: &[&str] = &["time offset", "start included", "end included"];

/// The function of that name, if FEEL comes with one.
pub fn named(name: &str) -> Option<&'static str> {
    SIGNATURES.iter().find(|(n, _)| *n == name).map(|(n, _)| *n)
}

/// Whether a name written with spaces is one FEEL itself brings: a function or a part of a value.
pub fn is_spaced_name(name: &str) -> bool {
    static NAMES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
        SIGNATURES.iter().map(|(n, _)| *n).chain(PROPERTY_NAMES.iter().copied()).filter(|n| n.contains(' ')).collect()
    });
    NAMES.contains(name)
}

/// Puts arguments given by name in order. `None` when the function has no such arguments.
pub fn positional(name: &str, given: &[(String, Value)]) -> Option<Vec<Value>> {
    // One key is a text; several are given as `keys`.
    if name == "context put" && given.iter().any(|(n, v)| n == "key" && matches!(v, Value::List(_))) {
        return None;
    }
    for (_, params) in SIGNATURES.iter().filter(|(n, _)| *n == name) {
        if given.iter().all(|(n, _)| params.contains(&n.as_str())) {
            let last = params.iter().rposition(|p| given.iter().any(|(n, _)| n == p)).map(|i| i + 1).unwrap_or(0);
            return Some(
                params[..last]
                    .iter()
                    .map(|p| given.iter().find(|(n, _)| n == p).map(|(_, v)| v.clone()).unwrap_or(Value::Null))
                    .collect(),
            );
        }
    }
    None
}

/// The element at a place counted from 1, or from the end with a negative number.
pub fn element<'a>(items: &'a [Value], position: &Number) -> Option<&'a Value> {
    let n = position.to_i64()?;
    let index = if n > 0 { n - 1 } else { items.len() as i64 + n };
    if n == 0 || index < 0 {
        return None;
    }
    items.get(index as usize)
}

/// One list given as such, or the arguments themselves as the list (`min(1, 2, 3)`).
fn list_of(args: &[Value]) -> Vec<Value> {
    match args {
        [Value::List(items)] => items.clone(),
        other => other.to_vec(),
    }
}

fn as_list(v: &Value) -> Vec<Value> {
    match v {
        Value::List(items) => items.clone(),
        other => vec![other.clone()],
    }
}

fn numbers(items: &[Value]) -> Option<Vec<Number>> {
    items.iter().map(|v| v.as_num().cloned()).collect()
}

fn sum(numbers: &[Number]) -> Option<Number> {
    numbers.iter().try_fold(Number::zero(), |total, n| total.add(n))
}

/// A whole number: where a place or a count is wanted, what follows the point is dropped.
fn whole(v: &Value) -> Option<i64> {
    match v {
        Value::Num(n) => n.trunc_i64(),
        _ => None,
    }
}

fn boolean(b: Option<bool>) -> Value {
    b.map(Value::Bool).unwrap_or(Value::Null)
}

fn round(n: &Value, scale: Option<&Value>, how: Rounding) -> Value {
    let Some(x) = n.as_num() else { return Value::Null };
    let scale = match scale {
        None => 0,
        Some(v) => match whole(v) {
            Some(s) if (-6111..=6176).contains(&s) => s,
            _ => return Value::Null,
        },
    };
    num(x.round(scale, how))
}

/// A pattern ready to be used. Most are run by the regex library; one that refers back to what
/// a group matched (`(a)\1`) needs the other one, which can do that.
enum Pattern {
    Plain(regex::Regex),
    Backward(Box<fancy_regex::Regex>),
}

impl Pattern {
    fn is_match(&self, text: &str) -> Option<bool> {
        match self {
            Pattern::Plain(re) => Some(re.is_match(text)),
            Pattern::Backward(re) => re.is_match(text).ok(),
        }
    }

    fn replace_all(&self, text: &str, with: &str) -> String {
        match self {
            Pattern::Plain(re) => re.replace_all(text, with).into_owned(),
            Pattern::Backward(re) => re.replace_all(text, with).into_owned(),
        }
    }

    fn split(&self, text: &str) -> Option<Vec<Value>> {
        match self {
            Pattern::Plain(re) => Some(re.split(text).map(Value::str).collect()),
            Pattern::Backward(re) => re.split(text).map(|part| part.ok().map(Value::str)).collect(),
        }
    }
}

fn pattern(text: &str, flags: Option<&Value>) -> Option<Pattern> {
    let flags = match flags {
        None | Some(Value::Null) => "",
        Some(Value::Str(f)) => f.as_str(),
        Some(_) => return None,
    };
    if flags.contains(|c| !matches!(c, 'i' | 's' | 'm' | 'x')) {
        return None;
    }
    // XPath writes "all of A except B" as [A-[B]], names the blocks of Unicode (\p{IsBasicLatin}),
    // and with the flag x leaves out white space everywhere but inside [ ].
    let loose = flags.contains('x');
    let mut translated = String::new();
    let mut in_class = 0;
    let mut backward = false;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '\\' => {
                // What follows the backslash, past white space that does not count.
                while loose && in_class == 0 && chars.get(i).is_some_and(|c| c.is_whitespace()) {
                    i += 1;
                }
                let Some(&next) = chars.get(i) else {
                    translated.push(c);
                    break;
                };
                i += 1;
                if matches!(next, 'p' | 'P') && chars.get(i) == Some(&'{') {
                    let end = i + chars[i..].iter().position(|c| *c == '}')?;
                    let name: String = chars[i + 1..end].iter().filter(|c| !(loose && c.is_whitespace())).collect();
                    i = end + 1;
                    match name.strip_prefix("Is").and_then(super::blocks::block) {
                        Some((first, last)) => {
                            let range = format!("\\x{{{first:X}}}-\\x{{{last:X}}}");
                            match (in_class > 0, next == 'p') {
                                (true, true) => translated.push_str(&range),
                                (true, false) => return None,
                                (false, true) => translated.push_str(&format!("[{range}]")),
                                (false, false) => translated.push_str(&format!("[^{range}]")),
                            }
                        }
                        None => translated.push_str(&format!("\\{next}{{{name}}}")),
                    }
                    continue;
                }
                backward |= in_class == 0 && next.is_ascii_digit() && next != '0';
                translated.push(c);
                translated.push(next);
            }
            '[' => {
                in_class += 1;
                translated.push(c);
            }
            ']' if in_class > 0 => {
                in_class -= 1;
                translated.push(c);
            }
            '-' if in_class > 0 && chars.get(i) == Some(&'[') => translated.push_str("--"),
            c if c.is_whitespace() && in_class == 0 && loose => {}
            _ => translated.push(c),
        }
    }
    if backward {
        let mut builder = fancy_regex::RegexBuilder::new(&translated);
        builder.crlf(true);
        builder.case_insensitive(flags.contains('i'));
        builder.dot_matches_new_line(flags.contains('s'));
        builder.multi_line(flags.contains('m'));
        return builder.build().ok().map(|re| Pattern::Backward(Box::new(re)));
    }
    let mut builder = RegexBuilder::new(&translated);
    builder.crlf(true);
    for flag in flags.chars() {
        match flag {
            'i' => builder.case_insensitive(true),
            's' => builder.dot_matches_new_line(true),
            'm' => builder.multi_line(true),
            _ => &mut builder,
        };
    }
    builder.build().ok().map(Pattern::Plain)
}

/// A replacement as XPath writes it (`$1`, `\$`) in the form the regex library reads.
fn replacement(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('$') => out.push_str("$$"),
                Some('\\') => out.push('\\'),
                _ => return None,
            },
            '$' => {
                let mut digits = String::new();
                while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    digits.push(*d);
                    chars.next();
                }
                if digits.is_empty() {
                    return None;
                }
                out.push_str(&format!("${{{digits}}}"));
            }
            other => out.push(other),
        }
    }
    Some(out)
}

fn date_of(v: &Value) -> Option<Day> {
    match v {
        Value::Date(d) => Some(*d),
        Value::DateTime(dt, _) => Some(dt.date()),
        _ => None,
    }
}

fn distinct(items: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for item in items {
        if !out.iter().any(|seen| value::equal(seen, item) == Some(true)) {
            out.push(item.clone());
        }
    }
    out
}

fn flatten(items: &[Value], out: &mut Vec<Value>) {
    for item in items {
        match item {
            Value::List(inner) => flatten(inner, out),
            other => out.push(other.clone()),
        }
    }
}

fn sorted_numbers(items: &[Value]) -> Option<Vec<Number>> {
    let mut numbers = numbers(items)?;
    numbers.sort_by(|a, b| a.order(b));
    Some(numbers)
}

/// Sorts with a function that says whether its first argument comes before its second.
fn sort_by(items: Vec<Value>, precedes: &Func) -> Vec<Value> {
    if items.len() <= 1 {
        return items;
    }
    let mut right = items;
    let left_half = right.len() / 2;
    let rest = right.split_off(left_half);
    let (left, right) = (sort_by(right, precedes), sort_by(rest, precedes));
    let mut out = Vec::with_capacity(left.len() + right.len());
    let (mut l, mut r) = (left.into_iter().peekable(), right.into_iter().peekable());
    loop {
        match (l.peek(), r.peek()) {
            (Some(a), Some(b)) => {
                // Take from the right only when it clearly comes first: equal elements keep their order.
                if matches!(apply(precedes, &[b.clone(), a.clone()]), Value::Bool(true)) {
                    out.extend(r.next());
                } else {
                    out.extend(l.next());
                }
            }
            (Some(_), None) => out.extend(l.next()),
            (None, Some(_)) => out.extend(r.next()),
            (None, None) => return out,
        }
    }
}

fn context_put(context: &Value, keys: &[Value], new: &Value) -> Value {
    let (Value::Ctx(entries), Some((Value::Str(key), rest))) = (context, keys.split_first()) else {
        return Value::Null;
    };
    let mut entries = entries.clone();
    let value = if rest.is_empty() {
        new.clone()
    } else {
        match entries.iter().find(|(k, _)| k == key) {
            Some((_, inner)) => match context_put(inner, rest, new) {
                Value::Null => return Value::Null,
                put => put,
            },
            None => return Value::Null,
        }
    };
    match entries.iter_mut().find(|(k, _)| k == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key.clone(), value)),
    }
    Value::Ctx(entries)
}

// -------------------------------------------------------------------- ranges

/// A point or a range as a range, and whether it was a point.
fn span(v: &Value) -> Option<(Range, bool)> {
    match v {
        Value::Range(r) => Some(((**r).clone(), false)),
        Value::Null | Value::List(_) | Value::Ctx(_) | Value::Func(_) | Value::Bool(_) => None,
        point => Some((Range { low: point.clone(), high: point.clone(), low_in: true, high_in: true, open: false }, true)),
    }
}

fn lt(a: &Value, b: &Value) -> Option<bool> {
    value::compare(a, b).map(|o| o == Ordering::Less)
}

fn same(a: &Value, b: &Value) -> Option<bool> {
    value::compare(a, b).map(|o| o == Ordering::Equal)
}

fn range_function(name: &str, a: &Value, b: &Value) -> Option<bool> {
    let ((x, x_point), (y, y_point)) = (span(a)?, span(b)?);
    let ranges_only = matches!(name, "meets" | "met by" | "overlaps" | "overlaps before" | "overlaps after");
    if ranges_only && (x_point || y_point) {
        return None;
    }
    let allowed = match name {
        "finishes" | "during" | "starts" => !y_point,
        "finished by" | "includes" | "started by" => !x_point,
        "coincides" => x_point == y_point,
        _ => true,
    };
    if !allowed {
        return None;
    }
    let includes = |x: &Range, y: &Range| -> Option<bool> {
        Some(
            (lt(&x.low, &y.low)? || (same(&x.low, &y.low)? && (x.low_in || !y.low_in)))
                && (lt(&y.high, &x.high)? || (same(&x.high, &y.high)? && (x.high_in || !y.high_in))),
        )
    };
    let starts = |x: &Range, y: &Range| -> Option<bool> {
        Some(
            same(&x.low, &y.low)?
                && x.low_in == y.low_in
                && (lt(&x.high, &y.high)? || (same(&x.high, &y.high)? && (!x.high_in || y.high_in))),
        )
    };
    let finishes = |x: &Range, y: &Range| -> Option<bool> {
        Some(
            same(&x.high, &y.high)?
                && x.high_in == y.high_in
                && (lt(&y.low, &x.low)? || (same(&x.low, &y.low)? && (!x.low_in || y.low_in))),
        )
    };
    let before = |x: &Range, y: &Range| -> Option<bool> {
        Some(lt(&x.high, &y.low)? || ((!x.high_in || !y.low_in) && same(&x.high, &y.low)?))
    };
    let overlaps_before = |x: &Range, y: &Range| -> Option<bool> {
        Some(
            (lt(&x.low, &y.low)? || (same(&x.low, &y.low)? && x.low_in && !y.low_in))
                && (lt(&y.low, &x.high)? || (same(&x.high, &y.low)? && x.high_in && y.low_in))
                && (lt(&x.high, &y.high)? || (same(&x.high, &y.high)? && (!x.high_in || y.high_in))),
        )
    };
    match name {
        "before" => before(&x, &y),
        "after" => before(&y, &x),
        "meets" => Some(x.high_in && y.low_in && same(&x.high, &y.low)?),
        "met by" => Some(x.low_in && y.high_in && same(&x.low, &y.high)?),
        "overlaps" => Some(
            (lt(&y.low, &x.high)? || (same(&x.high, &y.low)? && x.high_in && y.low_in))
                && (lt(&x.low, &y.high)? || (same(&x.low, &y.high)? && x.low_in && y.high_in)),
        ),
        "overlaps before" => overlaps_before(&x, &y),
        "overlaps after" => overlaps_before(&y, &x),
        "finishes" if x_point => Some(y.high_in && same(&y.high, &x.low)?),
        "finishes" => finishes(&x, &y),
        "finished by" if y_point => Some(x.high_in && same(&x.high, &y.low)?),
        "finished by" => finishes(&y, &x),
        "includes" if y_point => value::in_range(&y.low, &x),
        "includes" => includes(&x, &y),
        "during" if x_point => value::in_range(&x.low, &y),
        "during" => includes(&y, &x),
        "starts" if x_point => Some(y.low_in && same(&y.low, &x.low)?),
        "starts" => starts(&x, &y),
        "started by" if y_point => Some(x.low_in && same(&x.low, &y.low)?),
        "started by" => starts(&y, &x),
        "coincides" if x_point => same(&x.low, &y.low),
        "coincides" => Some(same(&x.low, &y.low)? && same(&x.high, &y.high)? && x.low_in == y.low_in && x.high_in == y.high_in),
        _ => None,
    }
}

// --------------------------------------------------------------------- calls

fn plain_number(text: &str) -> Option<Number> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    let ok = !fraction.is_empty()
        && whole.chars().all(|c| c.is_ascii_digit())
        && fraction.chars().all(|c| c.is_ascii_digit())
        && (!whole.is_empty() || digits.contains('.'));
    if !ok || digits.is_empty() {
        return None;
    }
    Number::parse(text)
}

/// Calls a function. Where the call gives nothing, it is tried again the way FEEL converts
/// arguments: a list of one element stands for that element, and a single value stands for a
/// list of one where the function wants a list first.
pub fn call(name: &str, args: &[Value]) -> Value {
    let first = call_exact(name, args);
    if !first.is_null() {
        return first;
    }
    if args.iter().any(|a| matches!(a, Value::List(items) if items.len() == 1)) {
        let unwrapped: Vec<Value> = args
            .iter()
            .map(|a| match a {
                Value::List(items) if items.len() == 1 => items[0].clone(),
                other => other.clone(),
            })
            .collect();
        let second = call_exact(name, &unwrapped);
        if !second.is_null() {
            return second;
        }
    }
    let wants_list = SIGNATURES.iter().any(|(n, params)| *n == name && params.first() == Some(&"list"));
    match args.split_first() {
        Some((single, rest)) if wants_list && !single.is_null() && !matches!(single, Value::List(_)) => {
            let mut wrapped = vec![Value::List(vec![single.clone()])];
            wrapped.extend(rest.iter().cloned());
            call_exact(name, &wrapped)
        }
        _ => first,
    }
}

fn call_exact(name: &str, args: &[Value]) -> Value {
    use Value::*;
    match (name, args) {
        // ------------------------------------------------------- conversion
        ("date", [Str(s)]) => value::parse_date(s).map(Date).unwrap_or(Null),
        ("date", [Date(d)]) => Date(*d),
        ("date", [DateTime(dt, _)]) => Date(dt.date()),
        ("date", [y, m, d]) => match (whole(y), whole(m), whole(d)) {
            (Some(y), Some(m), Some(d)) if (1..=12).contains(&m) && (1..=31).contains(&d) => {
                Day::from_ymd_opt(y, m as u32, d as u32).map(Date).unwrap_or(Null)
            }
            _ => Null,
        },
        ("time", [Str(s)]) => value::parse_time(s).map(|(t, z)| Time(t, z)).unwrap_or(Null),
        ("time", [Time(t, z)]) => Time(*t, z.clone()),
        ("time", [DateTime(dt, z)]) => Time(dt.time(), z.clone()),
        ("time", [Date(_)]) => Time(Clock::MIN, Zone::Offset(0)),
        ("time", [h, m, s]) | ("time", [h, m, s, Null]) => time_of(h, m, s, Zone::Local),
        ("time", [h, m, s, Days(offset)]) => {
            let seconds = offset / 1_000_000_000;
            if seconds.abs() > 14 * 3600 {
                return Null;
            }
            time_of(h, m, s, Zone::Offset(seconds as i32))
        }
        ("date and time", [Str(s)]) => value::parse_date_time(s).map(|(dt, z)| DateTime(dt, z)).unwrap_or(Null),
        ("date and time", [DateTime(dt, z)]) => DateTime(*dt, z.clone()),
        ("date and time", [Date(d)]) => DateTime(d.and_time(Clock::MIN), Zone::Local),
        ("date and time", [date, Time(t, z)]) => date_of(date).map(|d| DateTime(d.and_time(*t), z.clone())).unwrap_or(Null),
        ("duration", [Str(s)]) => value::parse_duration(s).unwrap_or(Null),
        ("duration", [d @ (Days(_) | Months(_))]) => d.clone(),
        ("years and months duration", [from, to]) => match (date_of(from), date_of(to)) {
            (Some(from), Some(to)) => Months(value::months_between(from, to)),
            _ => Null,
        },
        ("number", [Str(s)]) => plain_number(s.trim()).map(Num).unwrap_or(Null),
        ("number", [Num(n)]) => Num(n.clone()),
        ("number", [Str(s), grouping, decimal]) => {
            let grouping = match grouping {
                Null => None,
                Str(g) if matches!(g.as_str(), " " | "," | ".") => Some(g.as_str()),
                _ => return Null,
            };
            let decimal = match decimal {
                Null => None,
                Str(d) if matches!(d.as_str(), "," | ".") => Some(d.as_str()),
                _ => return Null,
            };
            if grouping.is_some() && grouping == decimal {
                return Null;
            }
            let mut text = s.clone();
            if let Some(g) = grouping {
                text = text.replace(g, "");
            }
            if let Some(d) = decimal {
                if d != "." && text.contains('.') {
                    return Null;
                }
                text = text.replace(d, ".");
            }
            plain_number(&text).map(Num).unwrap_or(Null)
        }
        ("string", [Null]) => Null,
        ("string", [v]) => Str(v.to_text()),
        ("context", [List(entries)]) => {
            let mut out: Vec<(String, Value)> = Vec::new();
            for entry in entries {
                match (entry.get("key"), entry.get("value")) {
                    (Some(Str(key)), Some(v)) if !out.iter().any(|(k, _)| k == key) => out.push((key.clone(), v.clone())),
                    _ => return Null,
                }
            }
            Ctx(out)
        }
        ("context", [entry @ Ctx(_)]) => call_exact("context", &[List(vec![entry.clone()])]),
        ("range", [Str(s)]) => super::range_literal(s).unwrap_or(Null),

        // ---------------------------------------------------------- boolean
        ("not", [Bool(b)]) => Bool(!b),

        // ----------------------------------------------------------- string
        ("substring", [Str(s), start]) => substring(s, start, None),
        ("substring", [Str(s), start, length]) => substring(s, start, Some(length)),
        ("string length", [Str(s)]) => int(s.chars().count() as i64),
        ("upper case", [Str(s)]) => Str(s.to_uppercase()),
        ("lower case", [Str(s)]) => Str(s.to_lowercase()),
        ("substring before", [Str(s), Str(m)]) => Str(s.find(m.as_str()).map(|at| s[..at].to_string()).unwrap_or_default()),
        ("substring after", [Str(s), Str(m)]) => {
            Str(s.find(m.as_str()).map(|at| s[at + m.len()..].to_string()).unwrap_or_default())
        }
        ("replace", [Str(input), Str(p), Str(with)]) | ("replace", [Str(input), Str(p), Str(with), Null]) => {
            replace(input, p, with, None)
        }
        ("replace", [Str(input), Str(p), Str(with), flags]) => replace(input, p, with, Some(flags)),
        ("contains", [Str(s), Str(m)]) => Bool(s.contains(m.as_str())),
        ("starts with", [Str(s), Str(m)]) => Bool(s.starts_with(m.as_str())),
        ("ends with", [Str(s), Str(m)]) => Bool(s.ends_with(m.as_str())),
        ("matches", [Str(input), Str(p)]) => boolean(pattern(p, None).and_then(|re| re.is_match(input))),
        ("matches", [Str(input), Str(p), flags]) => boolean(pattern(p, Some(flags)).and_then(|re| re.is_match(input))),
        ("split", [Str(s), Str(delimiter)]) => pattern(delimiter, None).and_then(|re| re.split(s)).map(List).unwrap_or(Null),
        ("string join", [list]) => join(list, ""),
        ("string join", [list, Null]) => join(list, ""),
        ("string join", [list, Str(delimiter)]) => join(list, delimiter),

        // ------------------------------------------------------------- list
        ("list contains", [List(items), element]) => Bool(items.iter().any(|i| value::equal(i, element) == Some(true))),
        ("count", args) if !args.is_empty() => int(list_of(args).len() as i64),
        ("min" | "max", args) if !args.is_empty() => {
            let items = list_of(args);
            let mut best: Option<&Value> = None;
            for item in &items {
                best = match best {
                    None if value::compare(item, item).is_some() => Some(item),
                    None => return Null,
                    Some(b) => match value::compare(item, b) {
                        Some(Ordering::Less) if name == "min" => Some(item),
                        Some(Ordering::Greater) if name == "max" => Some(item),
                        Some(_) => Some(b),
                        None => return Null,
                    },
                };
            }
            best.cloned().unwrap_or(Null)
        }
        ("sum", args) if !args.is_empty() => match numbers(&list_of(args)) {
            Some(n) if !n.is_empty() => num(sum(&n)),
            _ => Null,
        },
        ("product", args) if !args.is_empty() => match numbers(&list_of(args)) {
            Some(n) if !n.is_empty() => num(n.iter().try_fold(Number::from(1i64), |total, x| total.mul(x))),
            _ => Null,
        },
        ("mean", args) if !args.is_empty() => match numbers(&list_of(args)) {
            Some(n) if !n.is_empty() => num(sum(&n).and_then(|total| total.div(&Number::from(n.len())))),
            _ => Null,
        },
        ("median", args) if !args.is_empty() => match sorted_numbers(&list_of(args)) {
            Some(n) if !n.is_empty() => {
                let mid = n.len() / 2;
                if n.len() % 2 == 1 {
                    Num(n[mid].clone())
                } else {
                    num(n[mid - 1].add(&n[mid]).and_then(|both| both.div(&Number::from(2i64))))
                }
            }
            _ => Null,
        },
        ("stddev", args) if !args.is_empty() => match numbers(&list_of(args)) {
            Some(n) if n.len() > 1 => num((|| {
                let mean = sum(&n)?.div(&Number::from(n.len()))?;
                let mut squares = Number::zero();
                for x in &n {
                    let off = x.sub(&mean)?;
                    squares = squares.add(&off.mul(&off)?)?;
                }
                squares.div(&Number::from(n.len() - 1))?.sqrt()
            })()),
            _ => Null,
        },
        ("mode", args) if !args.is_empty() => match sorted_numbers(&list_of(args)) {
            Some(n) => {
                let mut counts: Vec<(Number, usize)> = Vec::new();
                for x in n {
                    match counts.last_mut() {
                        Some((value, count)) if *value == x => *count += 1,
                        _ => counts.push((x, 1)),
                    }
                }
                let most = counts.iter().map(|(_, c)| *c).max().unwrap_or(0);
                List(counts.into_iter().filter(|(_, c)| *c == most).map(|(v, _)| Num(v)).collect())
            }
            None => Null,
        },
        ("all" | "any", args) if !args.is_empty() => {
            let items = list_of(args);
            let decisive = name == "any";
            if items.iter().any(|i| matches!(i, Bool(b) if *b == decisive)) {
                Bool(decisive)
            } else if items.iter().all(|i| matches!(i, Bool(_))) {
                Bool(!decisive)
            } else {
                Null
            }
        }
        ("sublist", [List(items), start]) => sublist(items, start, None),
        ("sublist", [List(items), start, length]) => sublist(items, start, Some(length)),
        ("append", [list, rest @ ..]) if !rest.is_empty() => {
            let mut items = as_list(list);
            items.extend(rest.iter().cloned());
            List(items)
        }
        ("concatenate", args) if !args.is_empty() => List(args.iter().flat_map(as_list).collect()),
        ("insert before", [List(items), position, new]) => {
            let Some(n) = whole(position) else { return Null };
            let index = if n > 0 { n - 1 } else { items.len() as i64 + n };
            if n == 0 || index < 0 || index as usize >= items.len() {
                return Null;
            }
            let mut items = items.clone();
            items.insert(index as usize, new.clone());
            List(items)
        }
        ("remove", [List(items), position]) => {
            let Some(n) = whole(position) else { return Null };
            let index = if n > 0 { n - 1 } else { items.len() as i64 + n };
            if n == 0 || index < 0 || index as usize >= items.len() {
                return Null;
            }
            let mut items = items.clone();
            items.remove(index as usize);
            List(items)
        }
        ("reverse", [List(items)]) => List(items.iter().rev().cloned().collect()),
        ("index of", [List(items), wanted]) => List(
            items
                .iter()
                .enumerate()
                .filter(|(_, i)| value::equal(i, wanted) == Some(true))
                .map(|(at, _)| int(at as i64 + 1))
                .collect(),
        ),
        ("union", args) if !args.is_empty() => List(distinct(&args.iter().flat_map(as_list).collect::<Vec<_>>())),
        ("distinct values", [list]) => List(distinct(&as_list(list))),
        ("flatten", [list]) => {
            let mut out = Vec::new();
            flatten(&as_list(list), &mut out);
            List(out)
        }
        ("sort", [List(items)]) => {
            if items.windows(2).any(|w| value::compare(&w[0], &w[1]).is_none()) {
                return Null;
            }
            let mut items = items.clone();
            items.sort_by(|a, b| value::compare(a, b).unwrap_or(Ordering::Equal));
            List(items)
        }
        ("sort", [List(items), Func(precedes)]) => List(sort_by(items.clone(), precedes)),
        ("list replace", [List(items), Func(matcher), new]) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match apply(matcher, &[item.clone(), new.clone()]) {
                    Bool(true) => out.push(new.clone()),
                    Bool(false) => out.push(item.clone()),
                    _ => return Null,
                }
            }
            List(out)
        }
        ("list replace", [List(items), position, new]) => {
            let Some(n) = whole(position) else { return Null };
            let index = if n > 0 { n - 1 } else { items.len() as i64 + n };
            if n == 0 || index < 0 || index as usize >= items.len() {
                return Null;
            }
            let mut items = items.clone();
            items[index as usize] = new.clone();
            List(items)
        }

        // ---------------------------------------------------------- numbers
        ("decimal", [n, scale]) => round(n, Some(scale), Rounding::HalfEven),
        ("floor", [n]) => round(n, None, Rounding::Floor),
        ("floor", [n, scale]) => round(n, Some(scale), Rounding::Floor),
        ("ceiling", [n]) => round(n, None, Rounding::Ceiling),
        ("ceiling", [n, scale]) => round(n, Some(scale), Rounding::Ceiling),
        ("round up", [n]) => round(n, None, Rounding::Up),
        ("round up", [n, scale]) => round(n, Some(scale), Rounding::Up),
        ("round down", [n]) => round(n, None, Rounding::Down),
        ("round down", [n, scale]) => round(n, Some(scale), Rounding::Down),
        ("round half up", [n]) => round(n, None, Rounding::HalfUp),
        ("round half up", [n, scale]) => round(n, Some(scale), Rounding::HalfUp),
        ("round half down", [n]) => round(n, None, Rounding::HalfDown),
        ("round half down", [n, scale]) => round(n, Some(scale), Rounding::HalfDown),
        ("abs", [Num(n)]) => Num(n.abs()),
        ("abs", [Days(n)]) => Days(n.abs()),
        ("abs", [Months(n)]) => Months(n.abs()),
        ("modulo", [Num(a), Num(b)]) => num(a.modulo(b)),
        ("sqrt", [Num(n)]) => num(n.sqrt()),
        ("log", [Num(n)]) => num(n.ln()),
        ("exp", [Num(n)]) => num(n.exp()),
        // A number that is not whole is neither: DMN says nothing of it, and feelin and Camunda's
        // FEEL both answer false.
        ("odd" | "even", [Num(n)]) if !n.is_integer() => Bool(false),
        ("odd" | "even", [Num(n)]) => match n.modulo(&Number::from(2i64)) {
            Some(rest) => Bool(rest.is_zero() == (name == "even")),
            None => Null,
        },

        // -------------------------------------------------- dates and times
        ("now", []) => DateTime(Moment::now(), Zone::Offset(0)),
        ("today", []) => Date(Day::today()),
        ("day of week", [v]) => date_of(v).map(|d| Value::str(value::weekday_name(d))).unwrap_or(Null),
        ("month of year", [v]) => date_of(v).map(|d| Value::str(value::month_name(d))).unwrap_or(Null),
        ("day of year", [v]) => date_of(v).map(|d| int(d.ordinal() as i64)).unwrap_or(Null),
        ("week of year", [v]) => date_of(v).map(|d| int(d.iso_week() as i64)).unwrap_or(Null),
        ("is", [a, b]) => Bool(a.type_name() == b.type_name() && is_same(a, b)),
        ("is", [_]) => Bool(false),

        // --------------------------------------------------------- contexts
        ("get value", [Ctx(entries), Str(key)]) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or(Null),
        ("get value", [context @ Ctx(_), List(keys)]) if !keys.is_empty() => {
            let mut at = context.clone();
            for key in keys {
                at = match (&at, key) {
                    (Ctx(_), Str(key)) => at.get(key).cloned().unwrap_or(Null),
                    _ => return Null,
                };
            }
            at
        }
        ("get entries", [Ctx(entries)]) => List(
            entries.iter().map(|(k, v)| Ctx(vec![("key".into(), Value::str(k.clone())), ("value".into(), v.clone())])).collect(),
        ),
        ("context put", [context @ Ctx(_), key @ Str(_), new]) => context_put(context, std::slice::from_ref(key), new),
        ("context put", [context @ Ctx(_), List(keys), new]) => context_put(context, keys, new),
        ("context merge", [List(contexts)]) => {
            let mut out: Vec<(String, Value)> = Vec::new();
            for context in contexts {
                let Ctx(entries) = context else { return Null };
                for (k, v) in entries {
                    match out.iter_mut().find(|(key, _)| key == k) {
                        Some(entry) => entry.1 = v.clone(),
                        None => out.push((k.clone(), v.clone())),
                    }
                }
            }
            Ctx(out)
        }
        ("context merge", [context @ Ctx(_)]) => context.clone(),

        // ----------------------------------------------------------- ranges
        (
            "before" | "after" | "meets" | "met by" | "overlaps" | "overlaps before" | "overlaps after" | "finishes"
            | "finished by" | "includes" | "during" | "starts" | "started by" | "coincides",
            [a, b],
        ) => boolean(range_function(name, a, b)),
        _ => Null,
    }
}

fn is_same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Time(..), Value::Time(..)) | (Value::DateTime(..), Value::DateTime(..)) => a.to_text() == b.to_text(),
        _ => value::equal(a, b) == Some(true),
    }
}

fn time_of(h: &Value, m: &Value, s: &Value, zone: Zone) -> Value {
    let (Some(h), Some(m), Some(seconds)) = (whole(h), whole(m), s.as_num()) else { return Value::Null };
    let nanos = seconds.mul(&Number::from(1_000_000_000i64)).and_then(|n| n.round_i128());
    let Some(nanos) = nanos.filter(|n| (0..60_000_000_000).contains(n)) else { return Value::Null };
    if !(0..24).contains(&h) || !(0..60).contains(&m) {
        return Value::Null;
    }
    Clock::from_hms_nano_opt(h as u32, m as u32, (nanos / 1_000_000_000) as u32, (nanos % 1_000_000_000) as u32)
        .map(|t| Value::Time(t, zone))
        .unwrap_or(Value::Null)
}

fn substring(s: &str, start: &Value, length: Option<&Value>) -> Value {
    let chars: Vec<char> = s.chars().collect();
    let Some(start) = whole(start) else { return Value::Null };
    let from = if start > 0 { start - 1 } else { chars.len() as i64 + start };
    if start == 0 || from < 0 || from as usize >= chars.len() {
        return Value::Null;
    }
    let take = match length {
        None => chars.len(),
        Some(v) => match whole(v) {
            Some(n) if n >= 1 => n as usize,
            _ => return Value::Null,
        },
    };
    Value::Str(chars.iter().skip(from as usize).take(take).collect())
}

fn sublist(items: &[Value], start: &Value, length: Option<&Value>) -> Value {
    let Some(start) = whole(start) else { return Value::Null };
    let from = if start > 0 { start - 1 } else { items.len() as i64 + start };
    if start == 0 || from < 0 || from as usize >= items.len() {
        return Value::Null;
    }
    let take = match length {
        None => items.len(),
        Some(v) => match whole(v) {
            Some(n) if n >= 0 && from as usize + n as usize <= items.len() => n as usize,
            _ => return Value::Null,
        },
    };
    Value::List(items.iter().skip(from as usize).take(take).cloned().collect())
}

fn replace(input: &str, p: &str, with: &str, flags: Option<&Value>) -> Value {
    match (pattern(p, flags), replacement(with)) {
        (Some(re), Some(with)) => Value::Str(re.replace_all(input, with.as_str())),
        _ => Value::Null,
    }
}

fn join(list: &Value, delimiter: &str) -> Value {
    if list.is_null() {
        return Value::Null;
    }
    let mut parts = Vec::new();
    for item in as_list(list) {
        match item {
            Value::Str(s) => parts.push(s),
            Value::Null => {}
            _ => return Value::Null,
        }
    }
    Value::Str(parts.join(delimiter))
}
