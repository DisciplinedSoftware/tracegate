//! FEEL, the expression language of DMN decision tables and of BPMN tools that follow it.
//!
//! ```text
//! Applicant.Age >= 18 and Applicant.Country in ("NL", "BE")
//! if Score > 700 then "low" else "high"
//! sum(for line in Order.Lines return line.Price * line.Quantity)
//! date("2026-12-24") - duration("P7D")
//! ```
//!
//! What is here: numbers, text, true and false, null, dates, times, dates with times, both
//! kinds of duration, lists, contexts, ranges and functions; arithmetic (`+ - * / **`),
//! comparison, `between`, `in`, `and` and `or` with FEEL's three-valued logic, `if`, `for`,
//! `some` and `every`, filters and paths, `instance of`, names with spaces, and the functions
//! FEEL comes with (see `builtins`).
//!
//! FEEL does not fail where a value is missing or of the wrong kind: the answer is `null`. Only
//! text that cannot be read is an error. `test` turns a `null` into an error again, since a
//! condition has to say yes or no.
//!
//! Numbers are decimals of 34 significant digits, as the standard asks (see `number`): `0.1 +
//! 0.2` is `0.3`. JSON has no decimals: a number from JSON is taken as it is written there, and
//! a result that goes to JSON is a whole number when it is one that fits 64 bits and otherwise
//! the nearest 64-bit float; `string(n)` gives every digit.
//!
//! Dates run over the years -999999999 to 999999999. A time or a date with a time has an
//! offset (`+02:00`, `Z`), a zone name (`@Europe/Paris`), or neither; a zone name is compared
//! and subtracted by the rules of the IANA time-zone database that is built in (see
//! `temporal`), so the machine's own zone files play no part. Two times are equal when they
//! are the same second; `<` and `>` look at the fraction too.
//!
//! A function written in Java (`function(a) external { java: { class, method signature } }`)
//! is worked out here for the methods of `java.lang` that `java` lists; there is no Java
//! machine. Any other method, and PMML, gives null. Text from JSON stays text: `date(x)` makes
//! a date of it.

mod blocks;
mod builtins;
mod eval;
mod java;
mod number;
mod parse;
mod scope;
mod temporal;
#[cfg(test)]
mod tests;
mod value;

use std::collections::HashSet;

use serde_json::{Map, Value as Json};

pub use eval::{TypeCheck, apply, conforms, external_function, missing, path, reset_missing, too_deep, with_types};
pub use java::emulated as java_emulated;
pub use number::Number;
pub use parse::{Expr, Tests, Type, type_by_name};
pub use scope::Scope;
pub use value::{Func, Native, Range, Value, compare, equal, in_range};

pub type Vars = Map<String, Json>;

fn plain(name: &str) -> bool {
    !name.contains(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
}

/// The names in scope that the parser cannot find by itself: those with spaces or signs.
fn known_names(scope: &Scope) -> HashSet<String> {
    scope.names().into_iter().filter(|n| !plain(n)).map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ")).collect()
}

fn parse_with(text: &str, known: &HashSet<String>) -> Result<Expr, String> {
    // BPMN tools write a FEEL expression with a leading '='.
    let text = text.trim_start();
    let text = text.strip_prefix('=').unwrap_or(text);
    if text.trim().is_empty() {
        return Err("the expression is empty".into());
    }
    let mut parser = parse::Parser::new(text, known)?;
    let expr = parser.expression()?;
    parser.end()?;
    Ok(expr)
}

fn parse_tests_with(text: &str, known: &HashSet<String>) -> Result<Tests, String> {
    parse::Parser::new(text, known)?.unary_tests()
}

/// Reads an expression for a scope, to be worked out later with `value_of`.
pub fn parse(text: &str, scope: &Scope) -> Result<Expr, String> {
    parse_with(text, &known_names(scope))
}

/// Works out a parsed expression.
pub fn value_of(expr: &Expr, scope: &Scope) -> Value {
    eval::eval(expr, scope)
}

/// Works out an expression in a scope, keeping FEEL's own values (dates, functions).
pub fn evaluate_in(text: &str, scope: &Scope) -> Result<Value, String> {
    Ok(eval::eval(&parse(text, scope)?, scope))
}

/// Whether `input` passes the unary tests of a decision-table cell, in a scope. `None` when
/// that cannot be said (a value is missing or of another kind).
pub fn unary_tests_in(text: &str, input: &Value, scope: &Scope) -> Result<Option<bool>, String> {
    let tests = parse_tests_with(text, &known_names(scope))?;
    Ok(eval::test_all(&tests, input, scope))
}

/// Works out an expression over variables. The result is JSON: dates, times and durations as
/// ISO 8601 text, a range as it is written (`[1..5]`), a function as the text `function(a, b)`.
pub fn evaluate(text: &str, vars: &Vars) -> Result<Json, String> {
    Ok(evaluate_in(text, &Scope::from_vars(vars))?.to_json())
}

/// Works out a condition. A condition has to give true or false: anything else is an error
/// that says what is missing.
pub fn test(text: &str, vars: &Vars) -> Result<bool, String> {
    reset_missing();
    match evaluate_in(text, &Scope::from_vars(vars))? {
        Value::Bool(b) => Ok(b),
        Value::Null => Err(match missing().as_slice() {
            [] => "the condition gives no answer (null): a value in it is null or of a kind that cannot be compared".into(),
            [one] => format!("the condition gives no answer, because '{one}' is not set"),
            many => format!(
                "the condition gives no answer, because {} are not set",
                many.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ")
            ),
        }),
        other => Err(format!("a condition must be true or false, but this gives {}", other.to_json())),
    }
}

/// Whether `input` passes the tests of a decision-table cell: `-`, `< 5`, `[1..10]`, `"a", "b"`,
/// `not(...)`, or an expression about `?` (the input). A test that cannot be decided does not pass.
pub fn unary_tests(text: &str, input: &Json, vars: &Vars) -> Result<bool, String> {
    Ok(unary_tests_in(text, &Value::from_json(input), &Scope::from_vars(vars))? == Some(true))
}

/// Whether the text can be read as an expression. Names with spaces are accepted unseen.
pub fn check(text: &str) -> Result<(), String> {
    parse_with(text, &HashSet::new()).map(|_| ())
}

/// Whether the text can be read as the tests of a decision-table cell.
pub fn check_unary_tests(text: &str) -> Result<(), String> {
    parse_tests_with(text, &HashSet::new()).map(|_| ())
}

/// The Java methods that the `external` functions of an expression name, as (class, method
/// signature): what `java_emulated` can be asked about before anything is evaluated.
pub fn external_methods(text: &str) -> Vec<(String, String)> {
    let Ok(expr) = parse_with(text, &HashSet::new()) else { return Vec::new() };
    let mut out = Vec::new();
    parse::visit(&expr, &mut |e| {
        let Expr::Function { body, external: true, .. } = e else { return };
        let Expr::Context(entries) = &**body else { return };
        let entries = match entries.iter().find(|(k, _)| k == "java") {
            Some((_, Expr::Context(inner))) => inner,
            _ => entries,
        };
        let text_of = |key: &str| match entries.iter().find(|(k, _)| k == key) {
            Some((_, Expr::Lit(Value::Str(s)))) => Some(s.clone()),
            _ => None,
        };
        if let (Some(class), Some(method)) = (text_of("class"), text_of("method signature")) {
            out.push((class, method));
        }
    });
    out
}

/// `range("[1..5]")`: a range written as text, with plain values at its ends.
fn range_literal(text: &str) -> Option<Value> {
    let expr = parse_with(text, &HashSet::new()).ok()?;
    // An end is a plain value, or a date, a time or a duration made from text.
    let plain = |e: &Expr| match e {
        Expr::Lit(_) => true,
        Expr::Call(callee, parse::Args::Positional(args)) => {
            matches!(&**callee, Expr::Name(n) if matches!(n.as_str(), "date" | "time" | "date and time" | "duration"))
                && matches!(args.as_slice(), [Expr::Lit(Value::Str(_))])
        }
        _ => false,
    };
    match &expr {
        Expr::Range { low, high, .. } if plain(low) && plain(high) => {}
        _ => return None,
    }
    match eval::eval(&expr, &Scope::new()) {
        range @ Value::Range(_) => Some(range),
        _ => None,
    }
}
