//! Functions that a DMN file says are written in Java:
//!
//! ```text
//! function(a, b) external { java: { class: "java.lang.Math", method signature: "max(double, double)" } }
//! ```
//!
//! No Java runs here, and nothing from a file is ever handed to a Java machine. The static
//! methods of `java.lang` that such files usually name (`Math`, `String`, and the `valueOf` and
//! `parse...` of the number classes) are worked out by Tracegate itself, with Java's rules for
//! their arguments: an `int` takes a whole number that fits, a `char` a text of one character.
//! A method that is not in this table gives no function, so that calling it gives `null`.

use std::cmp::Ordering;
use std::rc::Rc;

use super::number::{Number, Rounding};
use super::value::{Func, Value};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Double,
    Float,
    Int,
    Long,
    Short,
    Byte,
    Char,
    Boolean,
    Text,
    Object,
    /// The rest of the arguments: `Object...`, written `[Ljava.lang.Object;`.
    Objects,
}

enum Arg {
    N(Number),
    S(String),
    B(bool),
    V(Value),
    Rest(Vec<Value>),
}

impl Arg {
    fn number(&self) -> Option<&Number> {
        match self {
            Arg::N(n) => Some(n),
            _ => None,
        }
    }
    fn real(&self) -> Option<f64> {
        self.number().map(Number::to_f64)
    }
    fn text(&self) -> Option<&str> {
        match self {
            Arg::S(s) => Some(s),
            _ => None,
        }
    }
}

type Call = Rc<dyn Fn(&[Arg]) -> Option<Value>>;

fn kind(name: &str) -> Option<Kind> {
    Some(match name.trim() {
        "double" | "java.lang.Double" => Kind::Double,
        "float" | "java.lang.Float" => Kind::Float,
        "int" | "java.lang.Integer" => Kind::Int,
        "long" | "java.lang.Long" => Kind::Long,
        "short" | "java.lang.Short" => Kind::Short,
        "byte" | "java.lang.Byte" => Kind::Byte,
        "char" | "java.lang.Character" => Kind::Char,
        "boolean" | "java.lang.Boolean" => Kind::Boolean,
        "java.lang.String" | "java.lang.CharSequence" => Kind::Text,
        "java.lang.Object" => Kind::Object,
        "[Ljava.lang.Object;"
        | "java.lang.Object..."
        | "java.lang.Object[]"
        | "[Ljava.lang.CharSequence;"
        | "java.lang.CharSequence..." => Kind::Objects,
        _ => return None,
    })
}

/// `max(double, double)`: the name of a method and the kinds of its parameters.
fn signature(text: &str) -> Option<(&str, Vec<Kind>)> {
    let (name, rest) = text.trim().split_once('(')?;
    let inner = rest.trim_end().strip_suffix(')')?;
    let kinds = if inner.trim().is_empty() { Vec::new() } else { inner.split(',').map(kind).collect::<Option<Vec<_>>>()? };
    Some((name.trim(), kinds))
}

/// A float as the number it is written as in its shortest form, as Java's `toString` gives it.
fn real(x: f64) -> Option<Value> {
    Number::from_f64(x).map(Value::Num)
}

fn single(x: f32) -> Option<Value> {
    if x.is_finite() { Number::parse(&format!("{x:e}")).map(Value::Num) } else { None }
}

/// An argument as Java would take it for a parameter of that kind. `None`: Java would refuse.
fn argument(kind: Kind, v: &Value) -> Option<Arg> {
    let whole = |low: i64, high: i64| match v {
        Value::Num(n) => n.to_i64().filter(|i| (low..=high).contains(i)).map(|i| Arg::N(Number::from(i))),
        _ => None,
    };
    match (kind, v) {
        (Kind::Double, Value::Num(n)) => Number::from_f64(n.to_f64()).map(Arg::N),
        (Kind::Float, Value::Num(n)) => {
            let x = n.to_f64() as f32;
            if x.is_finite() { Number::parse(&format!("{x:e}")).map(Arg::N) } else { None }
        }
        (Kind::Int, _) => whole(i32::MIN as i64, i32::MAX as i64),
        (Kind::Long, _) => whole(i64::MIN, i64::MAX),
        (Kind::Short, _) => whole(i16::MIN as i64, i16::MAX as i64),
        (Kind::Byte, _) => whole(i8::MIN as i64, i8::MAX as i64),
        (Kind::Char, Value::Str(s)) if s.chars().count() == 1 => Some(Arg::S(s.clone())),
        (Kind::Boolean, Value::Bool(b)) => Some(Arg::B(*b)),
        (Kind::Text, Value::Str(s)) => Some(Arg::S(s.clone())),
        (Kind::Object, v) => Some(Arg::V(v.clone())),
        _ => None,
    }
}

/// A number as Java writes a `double` or a `float`: `123.0`, `0.5`.
fn java_real_text(n: &Number) -> Option<String> {
    let size = n.abs().to_f64();
    if n.is_zero() {
        return Some("0.0".into());
    }
    if !(1e-3..1e7).contains(&size) {
        return None; // Java turns to its own exponent form here; not emulated
    }
    Some(if n.is_integer() { format!("{}.0", n.to_text()) } else { n.to_text() })
}

fn object_text(v: &Value) -> String {
    v.to_text()
}

/// `String.format` for the conversions that data usually needs: `%s`, `%d`, `%f`, `%.2f`, `%n`, `%%`.
fn format(pattern: &str, values: &[Value]) -> Option<String> {
    let mut out = String::new();
    let mut values = values.iter();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut precision: Option<i64> = None;
        if chars.peek() == Some(&'.') {
            chars.next();
            let mut digits = String::new();
            while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                digits.push(*d);
                chars.next();
            }
            precision = Some(digits.parse().ok()?);
        }
        match chars.next()? {
            '%' => out.push('%'),
            'n' => out.push('\n'),
            's' => out.push_str(&object_text(values.next()?)),
            'd' => out.push_str(&values.next()?.as_num()?.to_i64()?.to_string()),
            'f' => {
                let scale = precision.unwrap_or(6);
                let rounded = values.next()?.as_num()?.round(scale, Rounding::HalfUp)?;
                let text = rounded.to_text();
                let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
                out.push_str(whole);
                if scale > 0 {
                    out.push('.');
                    out.push_str(&format!("{fraction:0<width$}", width = scale as usize));
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

fn whole_text(text: &str, low: i64, high: i64) -> Option<Value> {
    let ok = text.strip_prefix(['-', '+']).unwrap_or(text).chars().all(|c| c.is_ascii_digit()) && !text.is_empty();
    let n: i64 = if ok { text.parse().ok()? } else { return None };
    (low..=high).contains(&n).then(|| Value::Num(Number::from(n)))
}

fn resolve(class: &str, name: &str, kinds: &[Kind]) -> Option<Call> {
    use Kind::*;
    let first = |args: &[Arg]| args.first().and_then(Arg::number).cloned();
    Some(match (class, name, kinds) {
        ("java.lang.Math", _, [Double]) => {
            let f: fn(f64) -> f64 = match name {
                "abs" => f64::abs,
                "sin" => f64::sin,
                "cos" => f64::cos,
                "tan" => f64::tan,
                "asin" => f64::asin,
                "acos" => f64::acos,
                "atan" => f64::atan,
                "sinh" => f64::sinh,
                "cosh" => f64::cosh,
                "tanh" => f64::tanh,
                "sqrt" => f64::sqrt,
                "cbrt" => f64::cbrt,
                "exp" => f64::exp,
                "expm1" => f64::exp_m1,
                "log" => f64::ln,
                "log10" => f64::log10,
                "log1p" => f64::ln_1p,
                "floor" => f64::floor,
                "ceil" => f64::ceil,
                "rint" => f64::round_ties_even,
                "signum" => |x| if x == 0.0 { x } else { x.signum() },
                "toRadians" => f64::to_radians,
                "toDegrees" => f64::to_degrees,
                // Math.round gives a long: the nearest whole number, a half going up.
                "round" => |x| (x + 0.5).floor(),
                _ => return None,
            };
            Rc::new(move |args| real(f(args[0].real()?)))
        }
        ("java.lang.Math", "abs", [Float | Int | Long]) => Rc::new(move |args| first(args).map(|n| Value::Num(n.abs()))),
        ("java.lang.Math", "round", [Float]) => {
            Rc::new(move |args| first(args)?.add(&Number::parse("0.5")?)?.round(0, Rounding::Floor).map(Value::Num))
        }
        ("java.lang.Math", "pow" | "atan2" | "hypot", [Double, Double]) => {
            let f: fn(f64, f64) -> f64 = match name {
                "pow" => f64::powf,
                "atan2" => f64::atan2,
                _ => f64::hypot,
            };
            Rc::new(move |args| real(f(args[0].real()?, args[1].real()?)))
        }
        ("java.lang.Math", "max" | "min", [a, b]) if a == b && matches!(a, Double | Float | Int | Long) => {
            let largest = name == "max";
            Rc::new(move |args| {
                let (x, y) = (args[0].number()?, args[1].number()?);
                Some(Value::Num(if (x.order(y) == Ordering::Greater) == largest { x.clone() } else { y.clone() }))
            })
        }
        ("java.lang.Math", "floorDiv" | "floorMod", [a, b]) if a == b && matches!(a, Int | Long) => {
            let division = name == "floorDiv";
            Rc::new(move |args| {
                let (x, y) = (args[0].number()?, args[1].number()?);
                if division { x.div(y)?.round(0, Rounding::Floor).map(Value::Num) } else { x.modulo(y).map(Value::Num) }
            })
        }
        ("java.lang.String", "valueOf", [Char]) => Rc::new(|args| args[0].text().map(Value::str)),
        ("java.lang.String", "valueOf", [Int | Long | Short | Byte]) => {
            Rc::new(move |args| first(args).map(|n| Value::str(n.to_text())))
        }
        ("java.lang.String", "valueOf", [Double | Float]) => Rc::new(move |args| java_real_text(&first(args)?).map(Value::str)),
        ("java.lang.String", "valueOf", [Boolean]) => Rc::new(|args| match &args[0] {
            Arg::B(b) => Some(Value::str(b.to_string())),
            _ => None,
        }),
        ("java.lang.String", "valueOf", [Object]) => Rc::new(|args| match &args[0] {
            Arg::V(v) => Some(Value::str(object_text(v))),
            _ => None,
        }),
        ("java.lang.String", "format", [Text, Objects]) => Rc::new(|args| match (&args[0], &args[1]) {
            (Arg::S(pattern), Arg::Rest(values)) => format(pattern, values).map(Value::str),
            _ => None,
        }),
        ("java.lang.String", "join", [Text, Objects]) => Rc::new(|args| match (&args[0], &args[1]) {
            (Arg::S(delimiter), Arg::Rest(values)) => values
                .iter()
                .map(|v| v.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
                .map(|parts| Value::str(parts.join(delimiter))),
            _ => None,
        }),
        ("java.lang.Integer", "valueOf" | "parseInt", [Text]) => {
            Rc::new(|args| whole_text(args[0].text()?, i32::MIN as i64, i32::MAX as i64))
        }
        ("java.lang.Long", "valueOf" | "parseLong", [Text]) => Rc::new(|args| whole_text(args[0].text()?, i64::MIN, i64::MAX)),
        ("java.lang.Short", "valueOf" | "parseShort", [Text]) => {
            Rc::new(|args| whole_text(args[0].text()?, i16::MIN as i64, i16::MAX as i64))
        }
        ("java.lang.Byte", "valueOf" | "parseByte", [Text]) => {
            Rc::new(|args| whole_text(args[0].text()?, i8::MIN as i64, i8::MAX as i64))
        }
        ("java.lang.Integer", "valueOf", [Int])
        | ("java.lang.Long", "valueOf", [Long])
        | ("java.lang.Short", "valueOf", [Short])
        | ("java.lang.Byte", "valueOf", [Byte])
        | ("java.lang.Double", "valueOf", [Double])
        | ("java.lang.Float", "valueOf", [Float]) => Rc::new(move |args| first(args).map(Value::Num)),
        ("java.lang.Double", "valueOf" | "parseDouble", [Text]) => {
            Rc::new(|args| real(args[0].text()?.trim().parse::<f64>().ok()?))
        }
        ("java.lang.Float", "valueOf" | "parseFloat", [Text]) => {
            Rc::new(|args| single(args[0].text()?.trim().parse::<f32>().ok()?))
        }
        ("java.lang.Boolean", "valueOf" | "parseBoolean", [Text]) => {
            Rc::new(|args| Some(Value::Bool(args[0].text()?.eq_ignore_ascii_case("true"))))
        }
        ("java.lang.Boolean", "valueOf", [Boolean]) => Rc::new(|args| match &args[0] {
            Arg::B(b) => Some(Value::Bool(*b)),
            _ => None,
        }),
        _ => return None,
    })
}

/// Whether Tracegate works this method out itself.
pub fn emulated(class: &str, method_signature: &str) -> bool {
    signature(method_signature).is_some_and(|(name, kinds)| resolve(class.trim(), name, &kinds).is_some())
}

/// The function a Java method stands for, with the parameter names the FEEL function gave it.
/// `None` when the method is not one of those Tracegate works out itself.
pub fn function(class: &str, method_signature: &str, params: Vec<String>) -> Option<Func> {
    let (name, kinds) = signature(method_signature)?;
    let call = resolve(class.trim(), name, &kinds)?;
    let native = move |args: &[Value]| -> Value {
        let mut converted = Vec::with_capacity(kinds.len());
        for (at, kind) in kinds.iter().enumerate() {
            if *kind == Kind::Objects {
                // What is left goes to the method as one array; a list given alone is that array.
                let rest = args.get(at..).unwrap_or_default();
                converted.push(Arg::Rest(match rest {
                    [Value::List(items)] => items.clone(),
                    other => other.to_vec(),
                }));
                break;
            }
            match args.get(at).and_then(|v| argument(*kind, v)) {
                Some(arg) => converted.push(arg),
                None => return Value::Null,
            }
        }
        let takes_rest = kinds.last() == Some(&Kind::Objects);
        if converted.len() != kinds.len() || (!takes_rest && args.len() != kinds.len()) {
            return Value::Null;
        }
        call(&converted).unwrap_or(Value::Null)
    };
    Some(Func::Native { params, call: Rc::new(native) })
}
