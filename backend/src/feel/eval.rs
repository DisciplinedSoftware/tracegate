//! Works a FEEL tree out to a value. Nothing here fails: what cannot be worked out is `null`,
//! as FEEL says. The names that were looked for and not found are remembered, so that whoever
//! asked can say why an answer is `null`.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::rc::Rc;

use super::builtins;
use super::parse::{Args, Expr, Iter, Op, Test, Tests, Type};
use super::scope::Scope;
use super::value::{self, Func, Range, Value};

const MAX_DEPTH: usize = 400;
/// How much of the stack functions that call each other may use before the answer is null.
const MAX_STACK: usize = 900 * 1024;
const MAX_ITERATIONS: usize = 1_000_000;

/// Says whether a value is of a type that is defined outside FEEL, by its name.
pub type TypeCheck = Rc<dyn Fn(&Value, &str) -> Option<bool>>;

thread_local! {
    static TYPES: RefCell<Option<TypeCheck>> = const { RefCell::new(None) };
    static MISSING: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    static STACK_BASE: Cell<usize> = const { Cell::new(0) };
}

/// Whether calls inside calls have used up the room there is for them. `outermost`: this is
/// the first call, from which the room is measured.
pub fn too_deep(outermost: bool) -> bool {
    let marker = 0u8;
    let here = std::hint::black_box(&marker) as *const u8 as usize;
    STACK_BASE.with(|base| {
        if outermost || base.get() == 0 {
            base.set(here);
        }
        base.get().abs_diff(here) > MAX_STACK
    })
}

/// Runs `work` with types defined outside FEEL (the item definitions of a DMN file) known to
/// `instance of` and to the parameters of functions.
pub fn with_types<T>(check: TypeCheck, work: impl FnOnce() -> T) -> T {
    let before = TYPES.with(|t| t.borrow_mut().replace(check));
    let out = work();
    TYPES.with(|t| *t.borrow_mut() = before);
    out
}

/// Forgets the names that were not found so far.
pub fn reset_missing() {
    MISSING.with(|m| m.borrow_mut().clear());
}

/// The names that were looked for and not found since the last `reset_missing`.
pub fn missing() -> Vec<String> {
    MISSING.with(|m| m.borrow().clone())
}

fn note_missing(name: &str) {
    MISSING.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() < 20 && !m.iter().any(|n| n == name) {
            m.push(name.to_string());
        }
    });
}

fn missing_mark() -> usize {
    MISSING.with(|m| m.borrow().len())
}

fn missing_rewind(mark: usize) {
    MISSING.with(|m| m.borrow_mut().truncate(mark));
}

fn and(a: &Value, b: impl FnOnce() -> Value) -> Value {
    match a {
        Value::Bool(false) => Value::Bool(false),
        Value::Bool(true) => match b() {
            Value::Bool(b) => Value::Bool(b),
            _ => Value::Null,
        },
        _ => match b() {
            Value::Bool(false) => Value::Bool(false),
            _ => Value::Null,
        },
    }
}

fn or(a: &Value, b: impl FnOnce() -> Value) -> Value {
    match a {
        Value::Bool(true) => Value::Bool(true),
        Value::Bool(false) => match b() {
            Value::Bool(b) => Value::Bool(b),
            _ => Value::Null,
        },
        _ => match b() {
            Value::Bool(true) => Value::Bool(true),
            _ => Value::Null,
        },
    }
}

fn truth(b: Option<bool>) -> Value {
    b.map(Value::Bool).unwrap_or(Value::Null)
}

/// `a op b` for the comparisons.
pub fn compare_op(op: Op, a: &Value, b: &Value) -> Option<bool> {
    match op {
        Op::Eq => value::equal(a, b),
        Op::Ne => value::equal(a, b).map(|same| !same),
        _ => {
            let order = value::compare(a, b)?;
            Some(match op {
                Op::Lt => order == Ordering::Less,
                Op::Le => order != Ordering::Greater,
                Op::Gt => order == Ordering::Greater,
                _ => order != Ordering::Less,
            })
        }
    }
}

/// A range written with brackets: both ends are there, of one kind that has an order, the
/// lower one first.
fn range_of(low: Value, high: Value, low_in: bool, high_in: bool) -> Value {
    match value::compare(&low, &high) {
        Some(Ordering::Less | Ordering::Equal) => Value::Range(Box::new(Range { low, high, low_in, high_in, open: false })),
        _ => Value::Null,
    }
}

/// A range written as a comparison without its left side: `< 5`, `>= 2`, `= 3`.
fn open_range(op: Op, end: Value) -> Value {
    if value::compare(&end, &end).is_none() {
        return Value::Null;
    }
    let (low, high, low_in, high_in) = match op {
        Op::Lt => (Value::Null, end, false, false),
        Op::Le => (Value::Null, end, false, true),
        Op::Gt => (end, Value::Null, false, false),
        Op::Ge => (end, Value::Null, true, false),
        Op::Eq => (end.clone(), end, true, true),
        _ => return Value::Null,
    };
    Value::Range(Box::new(Range { low, high, low_in, high_in, open: true }))
}

pub fn eval(e: &Expr, s: &Scope) -> Value {
    match e {
        Expr::Lit(v) => v.clone(),
        Expr::Name(name) => match s.get(name) {
            Some(v) => v.clone(),
            None => match builtins::named(name) {
                Some(known) => Value::Func(Rc::new(Func::Builtin(known))),
                None => {
                    note_missing(name);
                    Value::Null
                }
            },
        },
        Expr::Input => s.get("?").cloned().unwrap_or(Value::Null),
        Expr::List(items) => Value::List(items.iter().map(|i| eval(i, s)).collect()),
        Expr::Context(entries) => {
            let mut scope = s.clone();
            let mut out: Vec<(String, Value)> = Vec::new();
            for (key, expr) in entries {
                if out.iter().any(|(k, _)| k == key) {
                    return Value::Null; // a key may be given only once
                }
                let v = eval(expr, &scope);
                scope = scope.with(key, v.clone());
                out.push((key.clone(), v));
            }
            Value::Ctx(out)
        }
        Expr::Range { low, high, low_in, high_in } => range_of(eval(low, s), eval(high, s), *low_in, *high_in),
        Expr::Open(op, inner) => open_range(*op, eval(inner, s)),
        Expr::Neg(inner) => value::negate(&eval(inner, s)),
        Expr::Binary(op, l, r) => {
            let a = eval(l, s);
            match op {
                Op::And => return and(&a, || eval(r, s)),
                Op::Or => return or(&a, || eval(r, s)),
                _ => {}
            }
            let b = eval(r, s);
            match op {
                Op::Add => value::add(&a, &b),
                Op::Sub => value::subtract(&a, &b),
                Op::Mul => value::multiply(&a, &b),
                Op::Div => value::divide(&a, &b),
                Op::Pow => value::power(&a, &b),
                _ => truth(compare_op(*op, &a, &b)),
            }
        }
        Expr::Between(v, low, high) => {
            let (v, low, high) = (eval(v, s), eval(low, s), eval(high, s));
            and(&truth(compare_op(Op::Ge, &v, &low)), || truth(compare_op(Op::Le, &v, &high)))
        }
        Expr::In(v, tests) => {
            let v = eval(v, s);
            let scope = s.with("?", v.clone());
            let mut unknown = false;
            for test in tests {
                match test_one(test, &v, &scope) {
                    Some(true) => return Value::Bool(true),
                    Some(false) => {}
                    None => unknown = true,
                }
            }
            if unknown { Value::Null } else { Value::Bool(false) }
        }
        Expr::InstanceOf(v, kind) => truth(conforms(&eval(v, s), kind)),
        Expr::If(condition, then, otherwise) => match eval(condition, s) {
            Value::Bool(true) => eval(then, s),
            _ => eval(otherwise, s),
        },
        Expr::For(iters, body) => {
            let mut out = Vec::new();
            let mut budget = MAX_ITERATIONS;
            if iterate(iters, s, &mut budget, &mut |scope| {
                let scope = scope.with("partial", Value::List(out.clone()));
                out.push(eval(body, &scope));
                true
            }) {
                Value::List(out)
            } else {
                Value::Null
            }
        }
        Expr::Quantified { every, iters, condition } => {
            let (mut decided, mut unknown) = (false, false);
            let mut budget = MAX_ITERATIONS;
            let ok = iterate(iters, s, &mut budget, &mut |scope| match eval(condition, scope) {
                Value::Bool(b) if b != *every => {
                    decided = true;
                    false
                }
                Value::Bool(_) => true,
                _ => {
                    unknown = true;
                    true
                }
            });
            if decided {
                Value::Bool(!*every)
            } else if !ok || unknown {
                Value::Null
            } else {
                Value::Bool(*every)
            }
        }
        Expr::Path(base, name) => path(&eval(base, s), name),
        Expr::Filter(base, filter) => {
            let base = eval(base, s);
            if base.is_null() {
                return Value::Null;
            }
            let items = match base {
                Value::List(items) => items,
                other => vec![other],
            };
            // A filter that is a number picks the element at that place.
            let mark = missing_mark();
            let position = match &**filter {
                Expr::Lit(Value::Num(n)) => Some(n.clone()),
                Expr::Lit(_) => None,
                other => eval(other, s).as_num().cloned(),
            };
            missing_rewind(mark);
            if let Some(n) = position {
                return builtins::element(&items, &n).cloned().unwrap_or(Value::Null);
            }
            let mut kept = Vec::new();
            for item in items {
                let mut scope = s.with("item", item.clone());
                if let Value::Ctx(entries) = &item {
                    scope = scope.with_entries(entries);
                }
                if matches!(eval(filter, &scope), Value::Bool(true)) {
                    kept.push(item);
                }
            }
            Value::List(kept)
        }
        Expr::Call(callee, args) => {
            let function = eval(callee, s);
            let Value::Func(function) = function else {
                return Value::Null;
            };
            let own_name = match &**callee {
                Expr::Name(n) => Some(n.as_str()),
                _ => None,
            };
            let args = match args {
                Args::Positional(args) => args.iter().map(|a| eval(a, s)).collect::<Vec<_>>(),
                Args::Named(named) => {
                    let given: Vec<(String, Value)> = named.iter().map(|(n, a)| (n.clone(), eval(a, s))).collect();
                    let placed = match &*function {
                        Func::Builtin(name) => builtins::positional(name, &given),
                        Func::User { params, .. } | Func::Native { params, .. } => by_name(params, &given),
                    };
                    match placed {
                        Some(args) => args,
                        None => return Value::Null,
                    }
                }
            };
            apply_named(&function, &args, own_name)
        }
        Expr::Function { params, body, external } => {
            let (names, types): (Vec<String>, Vec<Option<Type>>) = params.iter().cloned().unzip();
            if *external {
                return external_function(&eval(body, s), names);
            }
            Value::Func(Rc::new(Func::User { params: names, types, body: body.clone(), scope: s.clone() }))
        }
    }
}

/// The function that the body of an `external` function names: `{ java: { class: "...",
/// method signature: "..." } }`, or those two entries alone as a DMN file boxes them. It is a
/// function only when Tracegate works that method out itself (see `java`); otherwise null.
pub fn external_function(spec: &Value, params: Vec<String>) -> Value {
    let java = spec.get("java").unwrap_or(spec);
    match (java.get("class"), java.get("method signature")) {
        (Some(Value::Str(class)), Some(Value::Str(method))) => {
            super::java::function(class, method, params).map(|f| Value::Func(Rc::new(f))).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    }
}

fn by_name(params: &[String], given: &[(String, Value)]) -> Option<Vec<Value>> {
    if given.iter().any(|(n, _)| !params.contains(n)) {
        return None;
    }
    Some(params.iter().map(|p| given.iter().find(|(n, _)| n == p).map(|(_, v)| v.clone()).unwrap_or(Value::Null)).collect())
}

/// Calls a function value with arguments in order.
pub fn apply(function: &Func, args: &[Value]) -> Value {
    apply_named(function, args, None)
}

fn apply_named(function: &Func, args: &[Value], own_name: Option<&str>) -> Value {
    match function {
        Func::Builtin(name) => builtins::call(name, args),
        Func::Native { params, call } => {
            if args.len() != params.len() {
                return Value::Null;
            }
            call(args)
        }
        Func::User { params, types, body, scope } => {
            if args.len() != params.len() {
                return Value::Null;
            }
            // An argument of another kind than its parameter was declared with: no answer.
            let mut args = args.to_vec();
            for (arg, kind) in args.iter_mut().zip(types) {
                let Some(kind) = kind else { continue };
                if arg.is_null() || conforms(arg, kind) != Some(false) {
                    continue;
                }
                match arg {
                    Value::List(items) if items.len() == 1 && conforms(&items[0], kind) == Some(true) => *arg = items[0].clone(),
                    _ => return Value::Null,
                }
            }
            let args = &args;
            let depth = DEPTH.with(|d| d.get());
            if depth >= MAX_DEPTH || too_deep(depth == 0) {
                return Value::Null;
            }
            let mut scope = scope.clone();
            // A function that was found by its name can call itself by that name.
            if let Some(name) = own_name
                && scope.get(name).is_none()
            {
                scope = scope.with(name, Value::Func(Rc::new(function.clone())));
            }
            for (param, arg) in params.iter().zip(args) {
                scope = scope.with(param, arg.clone());
            }
            DEPTH.with(|d| d.set(depth + 1));
            let out = eval(body, &scope);
            DEPTH.with(|d| d.set(depth));
            out
        }
    }
}

/// Runs `each` for every combination of the iterators. `false` when a domain is not a list or
/// a range of whole numbers, or when `each` asks to stop.
fn iterate(iters: &[(String, Iter)], s: &Scope, budget: &mut usize, each: &mut dyn FnMut(&Scope) -> bool) -> bool {
    let Some(((name, iter), rest)) = iters.split_first() else {
        return each(s);
    };
    let domain: Vec<Value> = match iter {
        Iter::List(list) => match eval(list, s) {
            Value::List(items) => items,
            Value::Null => return false,
            Value::Range(r) => match whole_numbers(&r.low, &r.high, r.low_in, r.high_in) {
                Some(items) => items,
                None => return false,
            },
            single => vec![single],
        },
        Iter::Range(from, to) => match whole_numbers(&eval(from, s), &eval(to, s), true, true) {
            Some(items) => items,
            None => return false,
        },
    };
    for item in domain {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        if !iterate(rest, &s.with(name, item), budget, each) {
            return false;
        }
    }
    true
}

/// The whole numbers (or the days) from one end to the other, counting down when the first is larger.
fn whole_numbers(from: &Value, to: &Value, from_in: bool, to_in: bool) -> Option<Vec<Value>> {
    match (from, to) {
        (Value::Num(a), Value::Num(b)) => {
            let (mut a, mut b) = (a.to_i64()?, b.to_i64()?);
            let step = if a <= b { 1 } else { -1 };
            if !from_in {
                a += step;
            }
            if !to_in {
                b -= step;
            }
            if b.abs_diff(a) as usize > MAX_ITERATIONS {
                return None;
            }
            let mut out = Vec::new();
            let mut at = a;
            while (step > 0 && at <= b) || (step < 0 && at >= b) {
                out.push(value::int(at));
                at += step;
            }
            Some(out)
        }
        (Value::Date(a), Value::Date(b)) => {
            let days = b.days() - a.days();
            if days.unsigned_abs() as usize > MAX_ITERATIONS {
                return None;
            }
            let step = if days >= 0 { 1 } else { -1 };
            let mut out = Vec::new();
            let mut at = 0;
            loop {
                out.push(Value::Date(a.plus_days(at)?));
                if at == days {
                    break;
                }
                at += step;
            }
            Some(out)
        }
        _ => None,
    }
}

/// `value.name`.
pub fn path(v: &Value, name: &str) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::Ctx(entries) => entries.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).unwrap_or(Value::Null),
        Value::List(items) => Value::List(items.iter().map(|i| path(i, name)).collect()),
        other => value::property(other, name).unwrap_or(Value::Null),
    }
}

/// Whether a value is of a type. `None` for a type that is not known here.
pub fn conforms(v: &Value, kind: &Type) -> Option<bool> {
    Some(match (kind, v) {
        (Type::Named(name), v) => return TYPES.with(|t| t.borrow().as_ref().and_then(|check| check(v, name))),
        (Type::Null, v) => v.is_null(),
        (_, Value::Null) => false,
        (Type::Any, _) => true,
        (Type::Number, v) => matches!(v, Value::Num(_)),
        (Type::String, v) => matches!(v, Value::Str(_)),
        (Type::Boolean, v) => matches!(v, Value::Bool(_)),
        (Type::Date, v) => matches!(v, Value::Date(_)),
        (Type::Time, v) => matches!(v, Value::Time(..)),
        (Type::DateTime, v) => matches!(v, Value::DateTime(..)),
        (Type::Days, v) => matches!(v, Value::Days(_)),
        (Type::Months, v) => matches!(v, Value::Months(_)),
        (Type::Function, v) => matches!(v, Value::Func(_)),
        (Type::List(inner), Value::List(items)) => {
            for item in items {
                if !conforms(item, inner)? {
                    return Some(false);
                }
            }
            true
        }
        (Type::Range(inner), Value::Range(r)) => {
            for end in [&r.low, &r.high] {
                if !end.is_null() && !conforms(end, inner)? {
                    return Some(false);
                }
            }
            true
        }
        (Type::Context(wanted), Value::Ctx(entries)) => {
            for (key, kind) in wanted {
                match entries.iter().find(|(k, _)| k == key) {
                    Some((_, v)) if v.is_null() || conforms(v, kind)? => {}
                    _ => return Some(false),
                }
            }
            true
        }
        _ => false,
    })
}

/// Whether `input` passes one test. `None` when that cannot be said.
pub fn test_one(test: &Test, input: &Value, scope_with_input: &Scope) -> Option<bool> {
    match test {
        Test::Any => Some(true),
        Test::Cmp(op, expr) => compare_op(*op, input, &eval(expr, scope_with_input)),
        Test::Expr { expr, uses_input } => {
            let wanted = eval(expr, scope_with_input);
            match wanted {
                Value::Bool(verdict) if *uses_input => Some(verdict),
                Value::Null if *uses_input => None,
                // `null` written out is a value like any other: the input is it or is not.
                Value::Null if matches!(expr, Expr::Lit(Value::Null)) => Some(input.is_null()),
                // Asking whether something is in nothing has no answer, unless it is nothing itself.
                Value::Null => input.is_null().then_some(true),
                Value::Range(r) => value::in_range(input, &r),
                Value::List(items) if !matches!(input, Value::List(_)) => {
                    let mut unknown = false;
                    for item in &items {
                        let hit = match item {
                            Value::Range(r) => value::in_range(input, r),
                            // A value of another kind is simply not the one looked for.
                            other => Some(value::equal(input, other) == Some(true)),
                        };
                        match hit {
                            Some(true) => return Some(true),
                            Some(false) => {}
                            None => unknown = true,
                        }
                    }
                    if unknown { None } else { Some(false) }
                }
                Value::List(items) => {
                    // A list is asked about: it passes when it is the list, or one of its elements.
                    if value::equal(input, &Value::List(items.clone())) == Some(true) {
                        return Some(true);
                    }
                    Some(items.iter().any(|item| value::equal(input, item) == Some(true)))
                }
                other => value::equal(input, &other),
            }
        }
    }
}

/// Whether `input` passes the tests of a decision-table cell.
pub fn test_all(tests: &Tests, input: &Value, s: &Scope) -> Option<bool> {
    let scope = s.with("?", input.clone());
    let mut unknown = false;
    for test in &tests.tests {
        match test_one(test, input, &scope) {
            Some(true) => return Some(!tests.negated),
            Some(false) => {}
            None => unknown = true,
        }
    }
    if unknown { None } else { Some(tests.negated) }
}
