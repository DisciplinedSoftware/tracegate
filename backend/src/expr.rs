//! Conditions on the outgoing flows of a gate, and `${...}` placeholders.
//!
//! A condition is a small expression over the item's variables:
//!
//! ```text
//! cargo_checks.ok
//! compare.max_error < 1e-6 and compare.cases >= 10
//! review.decision = "approved" or not strict
//! ```
//!
//! Operators: `= == != < <= > >=`, `and or not` (also `&& || !`), `+ - * / %`,
//! parentheses. Values: numbers, `"text"` or `'text'`, `true`, `false`, `null`,
//! and lists such as `['a', 'b']`. Positions in a list count from 0.
//!
//! What other tools write as JUEL (`${amount gt 100}`, with the `${ }` taken off) is read too:
//! `eq ne lt gt le ge`, `div mod`, `empty x`, and `condition ? this : that`.
//!
//! An expression that starts with `=` is FEEL, as BPMN tools mark it, and is worked out by
//! `crate::feel` with FEEL's own rules (positions count from 1, a variable that is not set is null).
//!
//! A variable that is not set is an error rather than `false`, so a misspelt
//! name stops the gate for a person instead of silently taking the default
//! path. Only `= null` and `!= null` accept a variable that is not set.

use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Num(f64),
    Str(String),
    Ident(String),
    Op(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Literal(Value),
    /// A variable, as a path: `a.b[0]`.
    Path(Vec<Segment>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    /// `empty x`: nothing, or a text, list or object with nothing in it.
    Empty(Box<Expr>),
    /// `condition ? this : that`.
    Choice(Box<Expr>, Box<Expr>, Box<Expr>),
    /// A list: `['a', 'b', 3]`.
    List(Vec<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Segment {
    Key(String),
    Index(usize),
}

const OPERATORS: &[&str] =
    &["==", "!=", "<=", ">=", "&&", "||", "=", "<", ">", "+", "-", "*", "/", "%", "(", ")", "[", "]", ".", "!", ",", "?", ":"];

fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            if i < chars.len() && matches!(chars[i], 'e' | 'E') {
                let mut j = i + 1;
                if j < chars.len() && matches!(chars[j], '+' | '-') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    i = j;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let s: String = chars[start..i].iter().collect();
            out.push(Token::Num(s.parse().map_err(|_| format!("'{s}' is not a number"))?));
        } else if c == '"' || c == '\'' {
            let mut s = String::new();
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err("a text value is missing its closing quote".into()),
                    Some(q) if *q == c => break,
                    Some('\\') if i + 1 < chars.len() => {
                        s.push(chars[i + 1]);
                        i += 2;
                    }
                    Some(x) => {
                        s.push(*x);
                        i += 1;
                    }
                }
            }
            i += 1;
            out.push(Token::Str(s));
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Token::Ident(chars[start..i].iter().collect()));
        } else {
            let rest: String = chars[i..chars.len().min(i + 2)].iter().collect();
            let op = OPERATORS.iter().find(|op| rest.starts_with(**op)).ok_or_else(|| format!("unexpected '{c}'"))?;
            out.push(Token::Op(op));
            i += op.len();
        }
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }
    fn op(&mut self, wanted: &[&'static str]) -> Option<&'static str> {
        let found = match self.peek()? {
            Token::Op(o) => wanted.iter().copied().find(|w| w == o),
            Token::Ident(word) => wanted.iter().copied().find(|w| w == word),
            _ => None,
        }?;
        self.pos += 1;
        Some(found)
    }
    fn binary(
        &mut self,
        ops: &[&'static str],
        next: fn(&mut Parser) -> Result<Expr, String>,
        repeat: bool,
    ) -> Result<Expr, String> {
        let mut left = next(self)?;
        while let Some(o) = self.op(ops) {
            let right = next(self)?;
            let name = match o {
                "&&" => "and",
                "||" => "or",
                "==" | "eq" => "=",
                "ne" => "!=",
                "lt" => "<",
                "le" => "<=",
                "gt" => ">",
                "ge" => ">=",
                "div" => "/",
                "mod" => "%",
                other => other,
            };
            left = Expr::Binary(name, Box::new(left), Box::new(right));
            if !repeat {
                break;
            }
        }
        Ok(left)
    }
    fn choice(&mut self) -> Result<Expr, String> {
        let condition = self.or()?;
        if self.op(&["?"]).is_none() {
            return Ok(condition);
        }
        let this = self.choice()?;
        self.op(&[":"]).ok_or("a ':' is missing after '?'")?;
        let that = self.choice()?;
        Ok(Expr::Choice(Box::new(condition), Box::new(this), Box::new(that)))
    }
    fn or(&mut self) -> Result<Expr, String> {
        self.binary(&["or", "||"], Parser::and, true)
    }
    fn and(&mut self) -> Result<Expr, String> {
        self.binary(&["and", "&&"], Parser::not, true)
    }
    fn not(&mut self) -> Result<Expr, String> {
        if self.op(&["not", "!"]).is_some() {
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.comparison()
    }
    fn comparison(&mut self) -> Result<Expr, String> {
        self.binary(&["==", "!=", "<=", ">=", "=", "<", ">", "eq", "ne", "lt", "le", "gt", "ge"], Parser::sum, false)
    }
    fn sum(&mut self) -> Result<Expr, String> {
        self.binary(&["+", "-"], Parser::product, true)
    }
    fn product(&mut self) -> Result<Expr, String> {
        self.binary(&["*", "/", "%", "div", "mod"], Parser::unary, true)
    }
    fn unary(&mut self) -> Result<Expr, String> {
        if self.op(&["-"]).is_some() {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        // `empty x`; a variable that happens to be called `empty` is followed by an operator or nothing.
        let operand_follows = matches!(
            self.tokens.get(self.pos + 1),
            Some(Token::Ident(_) | Token::Num(_) | Token::Str(_) | Token::Op("(" | "[" | "!" | "-"))
        );
        if matches!(self.peek(), Some(Token::Ident(word)) if word == "empty") && operand_follows {
            self.pos += 1;
            return Ok(Expr::Empty(Box::new(self.unary()?)));
        }
        self.primary()
    }
    fn primary(&mut self) -> Result<Expr, String> {
        let token = self.peek().cloned().ok_or("the expression ends too early")?;
        self.pos += 1;
        match token {
            Token::Num(n) => Ok(Expr::Literal(serde_json::json!(n))),
            Token::Str(s) => Ok(Expr::Literal(Value::String(s))),
            Token::Op("(") => {
                let inner = self.choice()?;
                self.op(&[")"]).ok_or("a ')' is missing")?;
                Ok(inner)
            }
            Token::Op("[") => {
                let mut items = Vec::new();
                if self.op(&["]"]).is_some() {
                    return Ok(Expr::List(items));
                }
                loop {
                    items.push(self.choice()?);
                    if self.op(&["]"]).is_some() {
                        return Ok(Expr::List(items));
                    }
                    self.op(&[","]).ok_or("a ',' or a ']' is missing in the list")?;
                }
            }
            Token::Ident(word) => match word.as_str() {
                "true" => Ok(Expr::Literal(Value::Bool(true))),
                "false" => Ok(Expr::Literal(Value::Bool(false))),
                "null" => Ok(Expr::Literal(Value::Null)),
                "and" | "or" | "not" => Err(format!("'{word}' is not expected here")),
                _ => self.path(word),
            },
            Token::Op(o) => Err(format!("'{o}' is not expected here")),
        }
    }
    fn path(&mut self, first: String) -> Result<Expr, String> {
        let mut segments = vec![Segment::Key(first)];
        loop {
            if self.op(&["."]).is_some() {
                match self.peek().cloned() {
                    Some(Token::Ident(k)) => segments.push(Segment::Key(k)),
                    _ => return Err("a name is expected after '.'".into()),
                }
                self.pos += 1;
            } else if self.op(&["["]).is_some() {
                match self.peek().cloned() {
                    Some(Token::Str(k)) => segments.push(Segment::Key(k)),
                    Some(Token::Num(n)) if n >= 0.0 && n.fract() == 0.0 => segments.push(Segment::Index(n as usize)),
                    _ => return Err("a text key or a position is expected inside '[ ]'".into()),
                }
                self.pos += 1;
                self.op(&["]"]).ok_or("a ']' is missing")?;
            } else {
                return Ok(Expr::Path(segments));
            }
        }
    }
}

/// The FEEL text of an expression marked as FEEL by a leading `=`.
pub fn feel(text: &str) -> Option<&str> {
    text.trim().strip_prefix('=').filter(|rest| !rest.starts_with('='))
}

/// Whether an expression can be read: FEEL when it starts with `=`, Tracegate's own otherwise.
pub fn check(text: &str) -> Result<(), String> {
    match feel(text) {
        Some(expression) => crate::feel::check(expression),
        None => parse(text).map(|_| ()),
    }
}

pub fn parse(text: &str) -> Result<Expr, String> {
    let text = text.trim();
    if text.trim().is_empty() {
        return Err("the expression is empty".into());
    }
    let mut p = Parser { tokens: tokenize(text)?, pos: 0 };
    let expr = p.choice()?;
    match p.peek() {
        None => Ok(expr),
        Some(Token::Op(o)) => Err(format!("'{o}' is not expected here")),
        Some(Token::Ident(w)) => Err(format!("'{w}' is not expected here")),
        Some(_) => Err("two values follow each other without an operator".into()),
    }
}

fn path_text(path: &[Segment]) -> String {
    let mut out = String::new();
    for (i, s) in path.iter().enumerate() {
        match s {
            Segment::Key(k) if i == 0 => out.push_str(k),
            Segment::Key(k) => {
                out.push('.');
                out.push_str(k);
            }
            Segment::Index(n) => out.push_str(&format!("[{n}]")),
        }
    }
    out
}

/// Looks a path up in the variables. `None` when any part of it is not set.
pub fn lookup<'v>(vars: &'v Map<String, Value>, path: &[Segment]) -> Option<&'v Value> {
    let mut current: Option<&Value> = None;
    for (i, s) in path.iter().enumerate() {
        current = match (s, current) {
            (Segment::Key(k), None) if i == 0 => vars.get(k),
            (Segment::Key(k), Some(Value::Object(m))) => m.get(k),
            (Segment::Index(n), Some(Value::Array(a))) => a.get(*n),
            _ => None,
        };
        current?;
    }
    current
}

fn number(v: &Value, what: &str) -> Result<f64, String> {
    v.as_f64().ok_or_else(|| format!("{what} needs numbers, but got {v}"))
}

fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| equal(p, q)),
        _ => a == b,
    }
}

impl Expr {
    /// `Ok(None)` stands for a variable that is not set; only `=` and `!=` accept it.
    fn value(&self, vars: &Map<String, Value>) -> Result<Option<Value>, String> {
        Ok(Some(match self {
            Expr::Literal(v) => v.clone(),
            Expr::List(items) => Value::Array(items.iter().map(|i| i.need(vars)).collect::<Result<Vec<_>, _>>()?),
            Expr::Path(path) => return Ok(lookup(vars, path).cloned()),
            Expr::Not(inner) => Value::Bool(!inner.truth(vars)?),
            Expr::Empty(inner) => Value::Bool(match inner.value(vars)? {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) => s.is_empty(),
                Some(Value::Array(a)) => a.is_empty(),
                Some(Value::Object(m)) => m.is_empty(),
                Some(_) => false,
            }),
            Expr::Choice(condition, this, that) => {
                return if condition.truth(vars)? { this.value(vars) } else { that.value(vars) };
            }
            Expr::Neg(inner) => serde_json::json!(-number(&inner.need(vars)?, "'-'")?),
            Expr::Binary(op, l, r) => match *op {
                "and" => Value::Bool(l.truth(vars)? && r.truth(vars)?),
                "or" => Value::Bool(l.truth(vars)? || r.truth(vars)?),
                "=" | "!=" => {
                    let (a, b) = (l.value(vars)?, r.value(vars)?);
                    // A variable that is not set may only be compared with null.
                    for (side, other, expr) in [(&a, &b, l), (&b, &a, r)] {
                        if side.is_none() && !matches!(other, Some(Value::Null)) {
                            expr.need(vars)?;
                        }
                    }
                    let same = equal(&a.unwrap_or(Value::Null), &b.unwrap_or(Value::Null));
                    Value::Bool(same == (*op == "="))
                }
                "<" | "<=" | ">" | ">=" => {
                    let (a, b) = (l.need(vars)?, r.need(vars)?);
                    let ordering = match (&a, &b) {
                        (Value::String(x), Value::String(y)) => x.partial_cmp(y),
                        _ => number(&a, op)?.partial_cmp(&number(&b, op)?),
                    }
                    .ok_or("the values cannot be compared")?;
                    Value::Bool(match *op {
                        "<" => ordering.is_lt(),
                        "<=" => ordering.is_le(),
                        ">" => ordering.is_gt(),
                        _ => ordering.is_ge(),
                    })
                }
                "+" => match (l.need(vars)?, r.need(vars)?) {
                    (Value::String(a), Value::String(b)) => Value::String(a + &b),
                    (a, b) => serde_json::json!(number(&a, "'+'")? + number(&b, "'+'")?),
                },
                _ => {
                    let (a, b) = (number(&l.need(vars)?, op)?, number(&r.need(vars)?, op)?);
                    serde_json::json!(match *op {
                        "-" => a - b,
                        "*" => a * b,
                        _ if b == 0.0 => return Err("division by zero".into()),
                        "%" => a % b,
                        _ => a / b,
                    })
                }
            },
        }))
    }

    fn need(&self, vars: &Map<String, Value>) -> Result<Value, String> {
        match (self.value(vars)?, self) {
            (Some(v), _) => Ok(v),
            (None, Expr::Path(p)) => Err(format!("variable '{}' is not set", path_text(p))),
            (None, _) => Err("a value is missing".into()),
        }
    }

    fn truth(&self, vars: &Map<String, Value>) -> Result<bool, String> {
        match self.need(vars)? {
            Value::Bool(b) => Ok(b),
            other => Err(format!("a condition must be true or false, but this gives {other}")),
        }
    }
}

/// Works out the value of an expression: a number, a text, a list, true or false.
pub fn evaluate(expression: &str, vars: &Map<String, Value>) -> Result<Value, String> {
    match feel(expression) {
        Some(text) => crate::feel::evaluate(text, vars),
        None => parse(expression)?.need(vars),
    }
}

/// Evaluates a condition to true or false.
pub fn test(condition: &str, vars: &Map<String, Value>) -> Result<bool, String> {
    match feel(condition) {
        Some(text) => crate::feel::test(text, vars),
        None => parse(condition)?.truth(vars),
    }
}

fn parse_path(text: &str) -> Result<Vec<Segment>, String> {
    match parse(text)? {
        Expr::Path(p) => Ok(p),
        _ => Err(format!("'${{{text}}}' must name a variable")),
    }
}

/// Replaces every `${name}` or `${a.b}` with the variable's value.
pub fn render(template: &str, vars: &Map<String, Value>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find('}').ok_or_else(|| format!("'{template}' has a '${{' without '}}'"))?;
        let name = after[..end].trim();
        let path = parse_path(name)?;
        match lookup(vars, &path) {
            Some(Value::String(s)) => out.push_str(s),
            Some(v @ (Value::Number(_) | Value::Bool(_))) => out.push_str(&v.to_string()),
            Some(Value::Null) | None => return Err(format!("variable '{name}' is not set")),
            Some(_) => return Err(format!("variable '{name}' is a list or an object and cannot be put into text")),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The top-level variable names a template refers to.
pub fn placeholders(template: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        if let Ok(path) = parse_path(after[..end].trim())
            && let Some(Segment::Key(root)) = path.first()
        {
            out.push(root.clone());
        }
        rest = &after[end + 1..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn vars() -> Map<String, Value> {
        json!({
            "checks": { "ok": true, "exit_code": 0 },
            "compare": { "max_error": 2.5e-7, "cases": 12, "names": ["a", "b"] },
            "decision": "approved",
            "strict": false,
            "nothing": null,
            "dir": "/srv/port",
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn evaluates_conditions() {
        let v = vars();
        for (text, expected) in [
            ("checks.ok", true),
            ("=checks.ok", true),
            ("not checks.ok", false),
            ("checks.exit_code = 0", true),
            ("checks.exit_code == 0 and compare.cases >= 10", true),
            ("compare.max_error < 1e-6", true),
            ("compare.max_error * 10 < 1e-6", false),
            ("decision = 'approved' or strict", true),
            ("decision != \"approved\" || strict", false),
            ("!(strict)", true),
            ("compare.names[1] = 'b'", true),
            ("compare['cases'] - 2 = 10", true),
            ("missing = null", true),
            ("nothing = null", true),
            ("checks.missing != null", false),
            ("-compare.cases < 0", true),
            ("(1 + 2) * 3 = 9", true),
            ("['a', compare.cases, 1 + 1] = ['a', 12, 2]", true),
            ("[] = []", true),
            ("'a' < 'b'", true),
            // as JUEL writes them
            ("compare.cases gt 10 and decision eq 'approved'", true),
            ("compare.cases le 12 && compare.cases ge 12 && compare.cases ne 3 && not (compare.cases lt 12)", true),
            ("compare.cases mod 5 == 2 and compare.cases % 5 == 2 and compare.cases div 4 == 3", true),
            ("empty missing and empty nothing and empty '' and empty [] and not empty decision", true),
            ("!empty compare.names", true),
            ("(strict ? 'a' : 'b') == 'b'", true),
            ("compare.cases > 10 ? checks.ok : strict", true),
        ] {
            assert_eq!(test(text, &v), Ok(expected), "{text}");
        }
    }

    #[test]
    fn a_leading_equals_sign_means_feel() {
        let v = vars();
        // The same variables, FEEL's rules: positions from 1, text in double quotes, null for what is missing.
        assert_eq!(test("=compare.names[1] = \"a\"", &v), Ok(true));
        assert_eq!(test("compare.names[1] = 'b'", &v), Ok(true));
        assert_eq!(evaluate("=if compare.cases > 10 then \"many\" else \"few\"", &v), Ok(json!("many")));
        assert_eq!(evaluate("=sum(for n in [1, 2, 3] return n * compare.cases)", &v), Ok(json!(72)));
        assert_eq!(evaluate("=missing", &v), Ok(Value::Null));
        assert!(test("=missing > 3", &v).unwrap_err().contains("'missing' is not set"));
        assert!(test("=compare.cases", &v).is_err(), "a condition has to say yes or no");
        assert!(check("=if a then b").is_err() && check("=if a then b else c").is_ok() && check("a ? b : c").is_ok());
        assert!(check("== 3").is_err());
    }

    #[test]
    fn words_that_are_operators_elsewhere_can_still_name_variables() {
        let v: Map<String, Value> = json!({ "empty": true, "lt": 3, "mod": 2 }).as_object().unwrap().clone();
        assert_eq!(test("empty = true", &v), Ok(true));
        assert_eq!(test("empty", &v), Ok(true));
        assert_eq!(test("lt lt 4 and mod eq 2", &v), Ok(true));
        assert_eq!(evaluate("7 mod mod", &v), Ok(json!(1.0)));
    }

    #[test]
    fn reports_problems_instead_of_guessing() {
        let v = vars();
        assert_eq!(test("chekcs.ok", &v), Err("variable 'chekcs.ok' is not set".into()));
        assert!(test("missing = 0", &v).unwrap_err().contains("'missing' is not set"));
        assert!(test("compare.cases", &v).unwrap_err().contains("must be true or false"));
        assert!(test("decision > 3", &v).is_err());
        assert!(test("1 / 0 = 1", &v).is_err());
        for bad in ["", "checks.", "a b", "(checks.ok", "checks.ok and", "'open", "a = = b", "a # b"] {
            assert!(parse(bad).is_err(), "{bad:?} should not parse");
        }
    }

    #[test]
    fn renders_placeholders() {
        let v = vars();
        assert_eq!(render("${dir}/target-${compare.cases}", &v), Ok("/srv/port/target-12".into()));
        assert_eq!(render("plain", &v), Ok("plain".into()));
        assert!(render("${port_dir}", &v).unwrap_err().contains("'port_dir' is not set"));
        assert!(render("${compare}", &v).is_err());
        assert!(render("${dir", &v).is_err());
        assert_eq!(placeholders("${dir}/x/${compare.cases} ${dir}"), vec!["dir", "compare", "dir"]);
    }
}
