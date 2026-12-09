//! The names an expression can see. A scope is a chain: adding a name makes a new scope that
//! shares everything before it, so a function can keep the scope it was written in for nothing.

use std::rc::Rc;

use serde_json::{Map, Value as Json};

use super::value::Value;

struct Link {
    name: String,
    value: Value,
    next: Option<Rc<Link>>,
}

#[derive(Clone, Default)]
pub struct Scope(Option<Rc<Link>>);

impl Scope {
    pub fn new() -> Scope {
        Scope(None)
    }

    pub fn from_vars(vars: &Map<String, Json>) -> Scope {
        let mut scope = Scope(None);
        for (name, value) in vars {
            scope = scope.with(name, Value::from_json(value));
        }
        scope
    }

    /// This scope with one more name; a name that was there before is hidden by the new one.
    pub fn with(&self, name: &str, value: Value) -> Scope {
        Scope(Some(Rc::new(Link { name: name.to_string(), value, next: self.0.clone() })))
    }

    /// This scope with the entries of a context as names.
    pub fn with_entries(&self, entries: &[(String, Value)]) -> Scope {
        let mut scope = self.clone();
        for (name, value) in entries {
            scope = scope.with(name, value.clone());
        }
        scope
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        let mut at = self.0.as_deref();
        while let Some(link) = at {
            if link.name == name {
                return Some(&link.value);
            }
            at = link.next.as_deref();
        }
        None
    }

    /// Every name in the scope, also those inside contexts: what the parser needs to know to
    /// read names that are written with spaces.
    pub fn names(&self) -> Vec<String> {
        fn inner(value: &Value, out: &mut Vec<String>, depth: usize) {
            if depth > 6 {
                return;
            }
            match value {
                Value::Ctx(entries) => {
                    for (k, v) in entries {
                        out.push(k.clone());
                        inner(v, out, depth + 1);
                    }
                }
                Value::List(items) => {
                    for item in items.iter().take(20) {
                        inner(item, out, depth + 1);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        let mut at = self.0.as_deref();
        while let Some(link) = at {
            out.push(link.name.clone());
            inner(&link.value, &mut out, 0);
            at = link.next.as_deref();
        }
        out
    }
}
