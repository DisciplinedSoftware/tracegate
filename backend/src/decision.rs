//! Decision tables: what a business-rule task evaluates.
//!
//! A table has input expressions, output names and rules. A rule has one test per input (`when`)
//! and one value per output (`then`). The hit policy says what happens when several rules match.
//!
//! ```yaml
//! decision:
//!   hit_policy: first            # unique (default), first, any, priority, collect, rule_order, output_order
//!   inputs: [ risk, tests.ok ]
//!   outputs: [ route, reviewers ]
//!   rules:
//!     - { when: [ "> 7", "-" ],        then: [ "'board'", 3 ] }
//!     - { when: [ "[3..7]", true ],    then: [ "'peer'", 1 ] }
//!     - { when: [ "-", "-" ],          then: [ "'none'", 0 ] }
//! ```
//!
//! A test is `-` (anything), a value (`'gold'`, `5`, `true`), a comparison (`> 5`, `<= limit`), a
//! range (`[1..5]`, `(1..5)`, `]1..5[`), several of these separated by commas (any of them), or
//! `not(...)`. Values are expressions of `crate::expr`; a single bare word that names no
//! variable (`gold`) is taken as text. Anything else that cannot be worked out, such as a sum
//! over a variable that is not set, is reported, not guessed at.
//!
//! With `language: feel` the table is written as DMN writes it: inputs and `then` entries are
//! FEEL expressions (`crate::feel`), `when` entries are FEEL unary tests. This is what a table
//! read from a DMN file becomes. Two more settings come from DMN: an output may have a
//! `default` (its value when no rule matches), and `shape: dmn` gives the result the way DMN
//! says, without `matched` and `rule`: the value of a single output or an object of several, a
//! list of those for the policies that gather, the number for an aggregation, null when no rule
//! matches.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::feel;

type Vars = Map<String, Value>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    #[serde(default)]
    hit_policy: String,
    /// For `collect`: sum, min, max or count of the first output.
    #[serde(default)]
    aggregation: String,
    #[serde(default)]
    inputs: Vec<Value>,
    outputs: Vec<Output>,
    #[serde(default)]
    rules: Vec<Rule>,
    /// Empty for Tracegate's own expressions, `feel` for FEEL.
    #[serde(default)]
    language: String,
    /// Empty for the result described at `evaluate`, `dmn` for the result DMN describes.
    #[serde(default)]
    shape: String,
    #[serde(default)]
    #[allow(dead_code)]
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Output {
    Name(String),
    Full {
        name: String,
        /// The possible values, best first: the order `priority` and `output_order` go by.
        #[serde(default)]
        values: Vec<Value>,
        /// The value when no rule matches: an expression, like a `then` entry.
        #[serde(default)]
        default: Option<Value>,
    },
}

impl Output {
    fn name(&self) -> &str {
        match self {
            Output::Name(n) | Output::Full { name: n, .. } => n.trim(),
        }
    }
    fn values(&self) -> &[Value] {
        match self {
            Output::Name(_) => &[],
            Output::Full { values, .. } => values,
        }
    }
    fn default(&self) -> Option<&Value> {
        match self {
            Output::Name(_) => None,
            Output::Full { default, .. } => default.as_ref().filter(|d| !d.is_null()),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    #[serde(default)]
    when: Vec<Value>,
    then: Vec<Value>,
    #[serde(default)]
    #[allow(dead_code)]
    description: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Policy {
    Unique,
    First,
    Any,
    Priority,
    Collect,
    RuleOrder,
    OutputOrder,
}

fn policy(table: &Table) -> Result<(Policy, String), String> {
    let text = table.hit_policy.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    let mut aggregation = table.aggregation.trim().to_ascii_lowercase();
    let policy = match text.as_str() {
        "" | "u" | "unique" => Policy::Unique,
        "f" | "first" => Policy::First,
        "a" | "any" => Policy::Any,
        "p" | "priority" => Policy::Priority,
        "c" | "collect" => Policy::Collect,
        "r" | "rule_order" => Policy::RuleOrder,
        "o" | "output_order" => Policy::OutputOrder,
        "c+" | "c<" | "c>" | "c#" => {
            aggregation = match &text[1..] {
                "+" => "sum",
                "<" => "min",
                ">" => "max",
                _ => "count",
            }
            .to_string();
            Policy::Collect
        }
        other => return Err(format!("unknown hit policy '{other}'")),
    };
    if !matches!(aggregation.as_str(), "" | "sum" | "min" | "max" | "count") {
        return Err(format!("unknown aggregation '{aggregation}' (use sum, min, max or count)"));
    }
    if !aggregation.is_empty() && policy != Policy::Collect {
        return Err("an aggregation needs the hit policy collect".into());
    }
    Ok((policy, aggregation))
}

fn read(table: &Value) -> Result<Table, String> {
    let table: Table = serde_json::from_value(table.clone()).map_err(|e| e.to_string())?;
    if table.outputs.is_empty() || table.outputs.iter().any(|o| o.name().is_empty()) {
        return Err("it needs at least one output, and every output a name".into());
    }
    policy(&table)?;
    if !matches!(table.language.trim(), "" | "tracegate" | "feel") {
        return Err(format!("unknown language '{}' (leave it out, or use feel)", table.language.trim()));
    }
    if !matches!(table.shape.trim(), "" | "dmn") {
        return Err(format!("unknown shape '{}' (leave it out, or use dmn)", table.shape.trim()));
    }
    for (i, rule) in table.rules.iter().enumerate() {
        if rule.when.len() > table.inputs.len() {
            return Err(format!("rule {} has {} tests for {} inputs", i + 1, rule.when.len(), table.inputs.len()));
        }
        if rule.then.len() != table.outputs.len() {
            return Err(format!("rule {} has {} values for {} outputs", i + 1, rule.then.len(), table.outputs.len()));
        }
    }
    Ok(table)
}

/// Whether the table can be read at all: what the validator of a process reports. For a table
/// in FEEL every cell is read as well.
pub fn check(table: &Value) -> Result<(), String> {
    let table = read(table)?;
    if table.language.trim() != "feel" {
        return Ok(());
    }
    for (i, input) in table.inputs.iter().enumerate() {
        if let Some(text) = input_text(input).filter(|t| !t.trim().is_empty()) {
            crate::feel::check(text).map_err(|p| format!("input {}: '{text}': {p}", i + 1))?;
        }
    }
    for output in &table.outputs {
        if let Some(Value::String(text)) = output.default().filter(|d| d.as_str().is_some_and(|t| !t.trim().is_empty())) {
            crate::feel::check(text).map_err(|p| format!("the default of output '{}': '{text}': {p}", output.name()))?;
        }
    }
    for (i, rule) in table.rules.iter().enumerate() {
        for test in rule.when.iter().filter_map(Value::as_str) {
            crate::feel::check_unary_tests(test).map_err(|p| format!("rule {}: '{test}': {p}", i + 1))?;
        }
        for entry in rule.then.iter().filter_map(Value::as_str).filter(|t| !t.trim().is_empty()) {
            crate::feel::check(entry).map_err(|p| format!("rule {}: '{entry}': {p}", i + 1))?;
        }
    }
    Ok(())
}

/// The expression of an input: the entry itself, or its `expression` when it is written as an object.
fn input_text(input: &Value) -> Option<&str> {
    match input {
        Value::String(s) => Some(s),
        Value::Object(o) => o.get("expression").and_then(Value::as_str),
        _ => None,
    }
}

fn text_of(entry: &Value) -> String {
    match entry {
        Value::Null => "-".into(),
        Value::String(s) => s.trim().to_string(),
        other => other.to_string(),
    }
}

fn plain_word(text: &str) -> bool {
    text.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The value an entry stands for. A scalar that is not text is itself.
fn value_of(entry: &Value, vars: &Vars) -> Result<Value, String> {
    match entry {
        Value::String(s) => text_value(s, vars),
        other => Ok(other.clone()),
    }
}

fn text_value(text: &str, vars: &Vars) -> Result<Value, String> {
    let text = text.trim();
    match crate::expr::evaluate(text, vars) {
        Ok(v) => Ok(v),
        Err(_) if plain_word(text) => Ok(json!(text)),
        Err(problem) => Err(format!("'{text}': {problem}")),
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64()?.partial_cmp(&y.as_f64()?),
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

/// Splits at the commas that are not inside quotes or brackets. A range may open with `]` and
/// close with `[`; counting brackets up and down still brings the depth back to zero after it.
fn alternatives(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut quote, mut from) = (Vec::new(), 0i32, None::<char>, 0);
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(text[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    parts.push(text[from..].trim());
    parts
}

fn range(test: &str) -> Option<(bool, &str, &str, bool)> {
    let open = test.chars().next()?;
    let close = test.chars().last()?;
    if !matches!(open, '[' | '(' | ']') || !matches!(close, ']' | ')' | '[') || test.len() < 2 {
        return None;
    }
    let (low, high) = test[1..test.len() - 1].split_once("..")?;
    Some((open == '[', low.trim(), high.trim(), close == ']'))
}

fn one_matches(test: &str, input: &Value, vars: &Vars) -> Result<bool, String> {
    let test = test.trim();
    if test.is_empty() || test == "-" {
        return Ok(true);
    }
    if let Some((closed_low, low, high, closed_high)) = range(test) {
        use std::cmp::Ordering::*;
        let (low, high) = (text_value(low, vars)?, text_value(high, vars)?);
        let above = matches!((order(input, &low), closed_low), (Some(Greater), _) | (Some(Equal), true));
        let below = matches!((order(input, &high), closed_high), (Some(Less), _) | (Some(Equal), true));
        return Ok(above && below);
    }
    for op in ["<=", ">=", "!=", "<", ">", "="] {
        if let Some(rest) = test.strip_prefix(op) {
            use std::cmp::Ordering::*;
            let wanted = text_value(rest, vars)?;
            let cmp = order(input, &wanted);
            return Ok(match op {
                "=" => same(input, &wanted),
                "!=" => !same(input, &wanted),
                "<" => cmp == Some(Less),
                "<=" => matches!(cmp, Some(Less | Equal)),
                ">" => cmp == Some(Greater),
                _ => matches!(cmp, Some(Greater | Equal)),
            });
        }
    }
    Ok(match text_value(test, vars)? {
        Value::Array(any) => any.iter().any(|v| same(input, v)),
        wanted => same(input, &wanted),
    })
}

fn matches(test: &Value, input: &Value, vars: &Vars) -> Result<bool, String> {
    let text = match test {
        Value::String(_) | Value::Null => text_of(test),
        // A number or a boolean written without quotes is the value itself.
        other => return Ok(same(input, other)),
    };
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("not(") && text.ends_with(')') {
        let inner = &text[4..text.len() - 1];
        for part in alternatives(inner) {
            if one_matches(part, input, vars)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    for part in alternatives(&text) {
        if one_matches(part, input, vars)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a table is written in: how its cells are read and what its values are.
trait Language {
    type V: Clone;
    /// The value of an input. One that is not set is null: a rule can still match it with `-`.
    fn input(&self, entry: &Value) -> Self::V;
    fn matches(&self, test: &Value, input: &Self::V) -> Result<bool, String>;
    fn output(&self, entry: &Value) -> Result<Self::V, String>;
    fn same(&self, a: &Self::V, b: &Self::V) -> bool;
    fn of_json(&self, v: &Value) -> Self::V;
    fn null(&self) -> Self::V;
    fn count(&self, n: usize) -> Self::V;
    fn list(&self, items: Vec<Self::V>) -> Self::V;
    fn object(&self, entries: Vec<(String, Self::V)>) -> Self::V;
    /// The sum, the smallest or the largest of the values.
    fn aggregate(&self, how: &str, values: &[Self::V], output: &str) -> Result<Self::V, String>;
}

struct Native<'a> {
    vars: &'a Vars,
}

impl Language for Native<'_> {
    type V = Value;
    fn input(&self, entry: &Value) -> Value {
        match input_text(entry) {
            Some(text) => crate::expr::evaluate(text, self.vars).unwrap_or(Value::Null),
            None => entry.clone(),
        }
    }
    fn matches(&self, test: &Value, input: &Value) -> Result<bool, String> {
        matches(test, input, self.vars)
    }
    fn output(&self, entry: &Value) -> Result<Value, String> {
        value_of(entry, self.vars)
    }
    fn same(&self, a: &Value, b: &Value) -> bool {
        same(a, b)
    }
    fn of_json(&self, v: &Value) -> Value {
        v.clone()
    }
    fn null(&self) -> Value {
        Value::Null
    }
    fn count(&self, n: usize) -> Value {
        json!(n)
    }
    fn list(&self, items: Vec<Value>) -> Value {
        Value::Array(items)
    }
    fn object(&self, entries: Vec<(String, Value)>) -> Value {
        Value::Object(entries.into_iter().collect())
    }
    fn aggregate(&self, how: &str, values: &[Value], output: &str) -> Result<Value, String> {
        let numbers: Vec<f64> = values.iter().filter_map(Value::as_f64).collect();
        if numbers.len() != values.len() {
            return Err(format!("the {how} needs numbers in output '{output}'"));
        }
        Ok(match how {
            "sum" => json!(numbers.iter().sum::<f64>()),
            "min" => numbers.iter().copied().reduce(f64::min).map(|n| json!(n)).unwrap_or(Value::Null),
            _ => numbers.iter().copied().reduce(f64::max).map(|n| json!(n)).unwrap_or(Value::Null),
        })
    }
}

struct Feel<'a> {
    scope: &'a feel::Scope,
}

impl Language for Feel<'_> {
    type V = feel::Value;
    fn input(&self, entry: &Value) -> feel::Value {
        match input_text(entry) {
            Some(text) if text.trim().is_empty() => feel::Value::Null,
            Some(text) => feel::evaluate_in(text, self.scope).unwrap_or(feel::Value::Null),
            None => feel::Value::from_json(entry),
        }
    }
    fn matches(&self, test: &Value, input: &feel::Value) -> Result<bool, String> {
        match test {
            Value::Null => Ok(true),
            Value::String(text) => {
                feel::unary_tests_in(text, input, self.scope).map(|m| m == Some(true)).map_err(|p| format!("'{text}': {p}"))
            }
            // A number or a boolean written without quotes is the value itself.
            other => Ok(feel::equal(input, &feel::Value::from_json(other)) == Some(true)),
        }
    }
    fn output(&self, entry: &Value) -> Result<feel::Value, String> {
        match entry {
            Value::String(text) if text.trim().is_empty() => Ok(feel::Value::Null),
            Value::String(text) => feel::evaluate_in(text, self.scope).map_err(|p| format!("'{text}': {p}")),
            other => Ok(feel::Value::from_json(other)),
        }
    }
    fn same(&self, a: &feel::Value, b: &feel::Value) -> bool {
        feel::equal(a, b) == Some(true)
    }
    fn of_json(&self, v: &Value) -> feel::Value {
        feel::Value::from_json(v)
    }
    fn null(&self) -> feel::Value {
        feel::Value::Null
    }
    fn count(&self, n: usize) -> feel::Value {
        feel::Value::Num(feel::Number::from(n))
    }
    fn list(&self, items: Vec<feel::Value>) -> feel::Value {
        feel::Value::List(items)
    }
    fn object(&self, entries: Vec<(String, feel::Value)>) -> feel::Value {
        feel::Value::Ctx(entries)
    }
    fn aggregate(&self, how: &str, values: &[feel::Value], output: &str) -> Result<feel::Value, String> {
        if values.is_empty() {
            return Ok(feel::Value::Null);
        }
        let function = feel::Func::Builtin(match how {
            "sum" => "sum",
            "min" => "min",
            _ => "max",
        });
        match feel::apply(&function, &[feel::Value::List(values.to_vec())]) {
            feel::Value::Null => {
                Err(format!("the {how} needs values of one kind that can be added or compared in output '{output}'"))
            }
            value => Ok(value),
        }
    }
}

/// What the rules of a table give for one set of inputs.
enum Outcome<V> {
    /// At most one rule counts: its number (from 1) and its values; and how many matched.
    Single(Option<(usize, Vec<V>)>, usize),
    /// The values no rule gave: the defaults of the outputs.
    Defaults(Vec<V>),
    Gathered(Vec<(usize, Vec<V>)>),
    Aggregated(V, usize),
}

/// Where a rule stands among the matching ones for `priority` and `output_order`: by the place
/// of its values in the lists of possible values, first output first.
fn ranks<L: Language>(lang: &L, outputs: &[Output], values: &[L::V]) -> Vec<usize> {
    outputs
        .iter()
        .zip(values)
        .map(|(output, value)| output.values().iter().position(|v| lang.same(&lang.of_json(v), value)).unwrap_or(usize::MAX))
        .collect()
}

fn decide<L: Language>(table: &Table, lang: &L) -> Result<Outcome<L::V>, String> {
    let (policy, aggregation) = policy(table)?;
    let inputs: Vec<L::V> = table.inputs.iter().map(|i| lang.input(i)).collect();
    let mut hits: Vec<(usize, Vec<L::V>)> = Vec::new();
    for (i, rule) in table.rules.iter().enumerate() {
        let mut all = true;
        for (test, input) in rule.when.iter().zip(&inputs) {
            if !lang.matches(test, input).map_err(|p| format!("rule {}: {p}", i + 1))? {
                all = false;
                break;
            }
        }
        if all {
            let values = rule
                .then
                .iter()
                .map(|v| lang.output(v))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|p| format!("rule {}: {p}", i + 1))?;
            hits.push((i + 1, values));
            if policy == Policy::First {
                break;
            }
        }
    }
    let matched = hits.len();
    if matched == 0 && table.outputs.iter().any(|o| o.default().is_some()) {
        let mut defaults = Vec::new();
        for output in &table.outputs {
            defaults.push(match output.default() {
                Some(entry) => lang.output(entry).map_err(|p| format!("the default of output '{}': {p}", output.name()))?,
                None => lang.null(),
            });
        }
        return Ok(Outcome::Defaults(defaults));
    }
    match policy {
        Policy::Unique if matched > 1 => {
            let rules: Vec<String> = hits.iter().map(|(i, _)| i.to_string()).collect();
            Err(format!("rules {} all match, but the hit policy is unique", rules.join(", ")))
        }
        Policy::Unique | Policy::First => Ok(Outcome::Single(hits.into_iter().next(), matched)),
        Policy::Any => {
            let differ = hits.windows(2).any(|w| w[0].1.iter().zip(&w[1].1).any(|(a, b)| !lang.same(a, b)));
            if differ {
                return Err("several rules match with different outputs, but the hit policy is any".into());
            }
            Ok(Outcome::Single(hits.into_iter().next(), matched))
        }
        Policy::Priority => {
            let best = hits.into_iter().min_by_key(|(i, values)| (ranks(lang, &table.outputs, values), *i));
            Ok(Outcome::Single(best, matched))
        }
        Policy::Collect | Policy::RuleOrder | Policy::OutputOrder => {
            if policy == Policy::OutputOrder {
                hits.sort_by_key(|(i, values)| (ranks(lang, &table.outputs, values), *i));
            }
            if aggregation == "count" {
                return Ok(Outcome::Aggregated(lang.count(matched), matched));
            }
            if !aggregation.is_empty() {
                let firsts: Vec<L::V> = hits.iter().map(|(_, values)| values[0].clone()).collect();
                let value = lang.aggregate(&aggregation, &firsts, table.outputs[0].name())?;
                return Ok(Outcome::Aggregated(value, matched));
            }
            Ok(Outcome::Gathered(hits))
        }
    }
}

/// The result as a business-rule task keeps it; see `evaluate`.
fn own_shape<L: Language>(table: &Table, lang: &L, outcome: Outcome<L::V>) -> L::V {
    let named =
        |values: Vec<L::V>| -> Vec<(String, L::V)> { table.outputs.iter().map(|o| o.name().to_string()).zip(values).collect() };
    match outcome {
        Outcome::Single(hit, matched) => {
            let rule = hit.as_ref().map(|(rule, _)| *rule);
            let mut out = hit.map(|(_, values)| named(values)).unwrap_or_default();
            out.push(("matched".into(), lang.count(matched)));
            if let Some(rule) = rule {
                out.push(("rule".into(), lang.count(rule)));
            }
            lang.object(out)
        }
        Outcome::Defaults(values) => {
            let mut out = named(values);
            out.push(("matched".into(), lang.count(0)));
            lang.object(out)
        }
        Outcome::Aggregated(value, matched) => lang.object(vec![
            ("matched".into(), lang.count(matched)),
            (table.outputs[0].name().to_string(), value.clone()),
            ("value".into(), value),
        ]),
        Outcome::Gathered(hits) => {
            let mut out = vec![("matched".into(), lang.count(hits.len()))];
            let firsts: Vec<L::V> = hits.iter().map(|(_, values)| values[0].clone()).collect();
            out.push(("results".into(), lang.list(hits.into_iter().map(|(_, values)| lang.object(named(values))).collect())));
            if table.outputs.len() == 1 {
                out.push(("values".into(), lang.list(firsts)));
            }
            lang.object(out)
        }
    }
}

/// The result as DMN describes it.
fn dmn_shape<L: Language>(table: &Table, lang: &L, outcome: Outcome<L::V>) -> L::V {
    let one = |mut values: Vec<L::V>| -> L::V {
        if table.outputs.len() == 1 {
            values.pop().unwrap_or_else(|| lang.null())
        } else {
            lang.object(table.outputs.iter().map(|o| o.name().to_string()).zip(values).collect())
        }
    };
    match outcome {
        Outcome::Single(None, _) => lang.null(),
        Outcome::Single(Some((_, values)), _) | Outcome::Defaults(values) => one(values),
        Outcome::Aggregated(value, _) => value,
        Outcome::Gathered(hits) => lang.list(hits.into_iter().map(|(_, values)| one(values)).collect()),
    }
}

fn shaped<L: Language>(table: &Table, lang: &L) -> Result<L::V, String> {
    let outcome = decide(table, lang)?;
    Ok(if table.shape.trim() == "dmn" { dmn_shape(table, lang, outcome) } else { own_shape(table, lang, outcome) })
}

/// Evaluates the table for the given variables. The result is what the business-rule task keeps
/// under its id: for one matching rule its outputs by name, with `matched` (how many rules
/// matched) and `rule` (which one, counted from 1); for a policy that gathers, `results` (one
/// object per matching rule) and, for a single output, `values`; for an aggregation, `value`.
/// With `shape: dmn` it is the bare result instead, as DMN describes it.
pub fn evaluate(table: &Value, vars: &Vars) -> Result<Value, String> {
    let table = read(table)?;
    if table.language.trim() == "feel" {
        let scope = feel::Scope::from_vars(vars);
        return shaped(&table, &Feel { scope: &scope }).map(|v| v.to_json());
    }
    shaped(&table, &Native { vars })
}

/// Evaluates a table written in FEEL in a scope, keeping FEEL's own values (dates, durations):
/// what a decision of a DMN file does with its table.
pub fn evaluate_feel(table: &Value, scope: &feel::Scope) -> Result<feel::Value, String> {
    let table = read(table)?;
    shaped(&table, &Feel { scope })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(v: Value) -> Vars {
        v.as_object().cloned().unwrap_or_default()
    }

    fn table() -> Value {
        json!({
            "hit_policy": "first",
            "inputs": ["risk", "tests.ok", "tier"],
            "outputs": ["route", "reviewers"],
            "rules": [
                { "when": ["> 7", "-", "-"], "then": ["'board'", 3] },
                { "when": ["[3..7]", true, "'gold', 'silver'"], "then": ["'peer'", "risk - 2"] },
                { "when": ["]0..3[", "-", "not(bronze)"], "then": ["light", 1] },
                { "when": [], "then": ["'none'", 0] },
            ]
        })
    }

    #[test]
    fn first_matching_rule_gives_the_outputs() {
        let run = |v: Value| evaluate(&table(), &vars(v)).unwrap();
        assert_eq!(run(json!({ "risk": 9, "tests": { "ok": false }, "tier": "gold" }))["route"], "board");
        let peer = run(json!({ "risk": 5, "tests": { "ok": true }, "tier": "silver" }));
        assert_eq!(
            (peer["route"].as_str(), peer["reviewers"].as_f64(), peer["rule"].as_u64()),
            (Some("peer"), Some(3.0), Some(2))
        );
        assert_eq!(
            run(json!({ "risk": 3, "tests": { "ok": false }, "tier": "gold" }))["route"],
            "none",
            "3 is in [3..7] but the tests failed, and not in ]0..3["
        );
        assert_eq!(run(json!({ "risk": 2, "tests": { "ok": false }, "tier": "gold" }))["route"], "light");
        assert_eq!(run(json!({ "risk": 2, "tests": { "ok": false }, "tier": "bronze" }))["route"], "none");
        assert_eq!(run(json!({}))["route"], "none", "inputs that are not set match only `-`");
    }

    #[test]
    fn hit_policies() {
        let base = |policy: &str, aggregation: &str| {
            json!({
                "hit_policy": policy, "aggregation": aggregation,
                "inputs": ["n"],
                "outputs": [{ "name": "grade", "values": ["high", "mid", "low"] }],
                "rules": [
                    { "when": ["> 0"], "then": ["'low'"] },
                    { "when": ["> 10"], "then": ["'high'"] },
                    { "when": ["> 5"], "then": ["'mid'"] },
                ]
            })
        };
        let v = vars(json!({ "n": 20 }));
        assert!(evaluate(&base("unique", ""), &v).unwrap_err().contains("rules 1, 2, 3 all match"));
        assert!(evaluate(&base("any", ""), &v).is_err());
        assert_eq!(evaluate(&base("priority", ""), &v).unwrap()["grade"], "high");
        assert_eq!(evaluate(&base("rule_order", ""), &v).unwrap()["values"], json!(["low", "high", "mid"]));
        assert_eq!(evaluate(&base("output_order", ""), &v).unwrap()["values"], json!(["high", "mid", "low"]));
        assert_eq!(evaluate(&base("collect", "count"), &v).unwrap()["value"], 3);
        assert_eq!(evaluate(&base("unique", ""), &vars(json!({ "n": 0 }))).unwrap(), json!({ "matched": 0 }));
        let sums = json!({ "hit_policy": "C+", "inputs": ["n"], "outputs": ["fee"],
            "rules": [{ "when": ["> 0"], "then": [5] }, { "when": ["> 10"], "then": ["n / 2"] }] });
        assert_eq!(evaluate(&sums, &v).unwrap()["fee"], 15.0);
    }

    #[test]
    fn says_what_is_wrong_with_a_table() {
        assert!(check(&json!({ "inputs": ["a"], "outputs": [], "rules": [] })).is_err());
        assert!(
            check(&json!({ "outputs": ["x"], "rules": [{ "when": ["1"], "then": [1] }] }))
                .unwrap_err()
                .contains("1 tests for 0 inputs")
        );
        assert!(check(&json!({ "hit_policy": "best", "outputs": ["x"] })).unwrap_err().contains("unknown hit policy"));
        assert!(check(&table()).is_ok());
    }

    fn feel_table() -> Value {
        json!({
            "language": "feel",
            "hit_policy": "first",
            "inputs": ["Applicant.Age", { "expression": "date(Applied)" }, "Tier"],
            "outputs": [{ "name": "route", "default": "\"manual\"" }, { "name": "fee", "default": 0 }],
            "rules": [
                { "when": ["< 18", "-", "-"], "then": ["\"refuse\"", "null"] },
                { "when": ["[18..65]", "> date(\"2026-06-30\")", "\"gold\", \"silver\""], "then": ["\"fast\"", "Base * 2"] },
                { "when": ["not([18..65])", "", "? != null and starts with(?, \"b\")"], "then": ["\"slow\"", "Base"] },
            ]
        })
    }

    #[test]
    fn a_table_in_feel() {
        let run = |v: Value| evaluate(&feel_table(), &vars(v)).unwrap();
        let fast = run(json!({ "Applicant": { "Age": 30 }, "Applied": "2026-12-01", "Tier": "silver", "Base": 10 }));
        assert_eq!(fast, json!({ "route": "fast", "fee": 20, "matched": 1, "rule": 2 }));
        let early = run(json!({ "Applicant": { "Age": 30 }, "Applied": "2026-01-01", "Tier": "gold", "Base": 10 }));
        assert_eq!(early, json!({ "route": "manual", "fee": 0, "matched": 0 }), "no rule matches: the defaults");
        assert_eq!(run(json!({ "Applicant": { "Age": 70 }, "Tier": "bronze", "Base": 3 }))["route"], "slow");
        assert_eq!(
            run(json!({ "Applicant": { "Age": 12 } })),
            json!({ "route": "refuse", "fee": null, "matched": 1, "rule": 1 })
        );
        assert_eq!(run(json!({}))["route"], "manual", "inputs that are not set match only `-`");
        assert!(check(&feel_table()).is_ok());

        let mut broken = feel_table();
        broken["rules"][0]["when"][0] = json!("< ");
        assert!(check(&broken).unwrap_err().starts_with("rule 1: '< ':"));
        assert!(evaluate(&broken, &Map::new()).unwrap_err().starts_with("rule 1: '< ':"));
        broken = feel_table();
        broken["language"] = json!("juel");
        assert!(check(&broken).unwrap_err().contains("unknown language"));
    }

    #[test]
    fn the_shape_dmn_gives() {
        let table = |policy: &str, aggregation: &str, outputs: Value| {
            json!({
                "language": "feel", "shape": "dmn", "hit_policy": policy, "aggregation": aggregation,
                "inputs": ["n"],
                "outputs": outputs,
                "rules": [
                    { "when": ["> 0"], "then": ["\"low\"", 1] },
                    { "when": ["> 10"], "then": ["\"high\"", 3] },
                    { "when": ["> 5"], "then": ["\"mid\"", 2] },
                ]
            })
        };
        let both = json!([{ "name": "grade", "values": ["high", "mid", "low"] }, "points"]);
        let v = vars(json!({ "n": 20 }));
        assert_eq!(evaluate(&table("first", "", both.clone()), &v).unwrap(), json!({ "grade": "low", "points": 1 }));
        assert_eq!(evaluate(&table("priority", "", both.clone()), &v).unwrap(), json!({ "grade": "high", "points": 3 }));
        assert_eq!(evaluate(&table("unique", "", both.clone()), &vars(json!({ "n": 0 }))).unwrap(), Value::Null);
        assert_eq!(
            evaluate(&table("output_order", "", both.clone()), &v).unwrap(),
            json!([{ "grade": "high", "points": 3 }, { "grade": "mid", "points": 2 }, { "grade": "low", "points": 1 }])
        );
        let one = |policy: &str, aggregation: &str| {
            let mut t = table(policy, aggregation, json!(["points"]));
            for rule in t["rules"].as_array_mut().unwrap() {
                rule["then"].as_array_mut().unwrap().remove(0);
            }
            evaluate(&t, &v).unwrap()
        };
        assert_eq!(one("first", ""), json!(1));
        assert_eq!(one("collect", ""), json!([1, 3, 2]));
        assert_eq!(one("collect", "sum"), json!(6));
        assert_eq!(one("collect", "max"), json!(3));
        assert_eq!(one("collect", "count"), json!(3));
    }
}
