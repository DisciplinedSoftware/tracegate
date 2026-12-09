//! Reads FEEL text into a tree.
//!
//! FEEL lets a name contain spaces (`Applicant Age`, `date and time`), so where a name ends
//! depends on which names exist. The reader is told the names in scope and takes the longest one
//! that fits; words that follow each other and form no known name are read as one name, since
//! two names side by side mean nothing else.

use std::collections::HashSet;
use std::rc::Rc;

use super::number::Number;
use super::value::{Value, parse_temporal};

#[derive(Clone, Debug, PartialEq, Copy)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Lit(Value),
    Name(String),
    /// `?`: the value a unary test is asked about.
    Input,
    List(Vec<Expr>),
    Context(Vec<(String, Expr)>),
    Range {
        low: Box<Expr>,
        high: Box<Expr>,
        low_in: bool,
        high_in: bool,
    },
    /// `< 5` where a value is expected: the range of everything below 5.
    Open(Op, Box<Expr>),
    Neg(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
    Between(Box<Expr>, Box<Expr>, Box<Expr>),
    In(Box<Expr>, Vec<Test>),
    InstanceOf(Box<Expr>, Type),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    For(Vec<(String, Iter)>, Box<Expr>),
    Quantified {
        every: bool,
        iters: Vec<(String, Iter)>,
        condition: Box<Expr>,
    },
    Path(Box<Expr>, String),
    Filter(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Args),
    Function {
        params: Vec<(String, Option<Type>)>,
        body: Rc<Expr>,
        external: bool,
    },
}

/// Calls `each` for an expression and for every expression inside it.
pub fn visit(e: &Expr, each: &mut dyn FnMut(&Expr)) {
    each(e);
    let tests = |tests: &[Test], each: &mut dyn FnMut(&Expr)| {
        for test in tests {
            match test {
                Test::Any => {}
                Test::Cmp(_, inner) | Test::Expr { expr: inner, .. } => visit(inner, each),
            }
        }
    };
    let iters = |iters: &[(String, Iter)], each: &mut dyn FnMut(&Expr)| {
        for (_, iter) in iters {
            match iter {
                Iter::List(list) => visit(list, each),
                Iter::Range(from, to) => {
                    visit(from, each);
                    visit(to, each);
                }
            }
        }
    };
    match e {
        Expr::Lit(_) | Expr::Name(_) | Expr::Input => {}
        Expr::List(items) => items.iter().for_each(|i| visit(i, each)),
        Expr::Context(entries) => entries.iter().for_each(|(_, v)| visit(v, each)),
        Expr::Range { low, high, .. } => {
            visit(low, each);
            visit(high, each);
        }
        Expr::Open(_, inner) | Expr::Neg(inner) | Expr::InstanceOf(inner, _) | Expr::Path(inner, _) => visit(inner, each),
        Expr::Binary(_, a, b) | Expr::Filter(a, b) => {
            visit(a, each);
            visit(b, each);
        }
        Expr::Between(a, b, c) | Expr::If(a, b, c) => {
            visit(a, each);
            visit(b, each);
            visit(c, each);
        }
        Expr::In(v, list) => {
            visit(v, each);
            tests(list, each);
        }
        Expr::For(list, body) => {
            iters(list, each);
            visit(body, each);
        }
        Expr::Quantified { iters: list, condition, .. } => {
            iters(list, each);
            visit(condition, each);
        }
        Expr::Call(callee, args) => {
            visit(callee, each);
            match args {
                Args::Positional(args) => args.iter().for_each(|a| visit(a, each)),
                Args::Named(args) => args.iter().for_each(|(_, a)| visit(a, each)),
            }
        }
        Expr::Function { body, .. } => visit(body, each),
    }
}

#[derive(Clone, Debug)]
pub enum Iter {
    List(Expr),
    Range(Expr, Expr),
}

#[derive(Clone, Debug)]
pub enum Args {
    Positional(Vec<Expr>),
    Named(Vec<(String, Expr)>),
}

#[derive(Clone, Debug)]
pub enum Test {
    /// `-`: anything.
    Any,
    Cmp(Op, Expr),
    Expr {
        expr: Expr,
        /// The test mentions `?`: when it gives true or false, that is the verdict.
        uses_input: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Tests {
    pub negated: bool,
    pub tests: Vec<Test>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Any,
    Null,
    Number,
    String,
    Boolean,
    Date,
    Time,
    DateTime,
    Days,
    Months,
    List(Box<Type>),
    Context(Vec<(String, Type)>),
    Range(Box<Type>),
    Function,
    /// A type defined elsewhere, by name.
    Named(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(Number),
    Str(String),
    At(String),
    Word(String),
    Sym(&'static str),
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    start: usize,
    end: usize,
}

const SYMBOLS: &[&str] = &[
    "**", "..", "<=", ">=", "!=", "->", "=", "<", ">", "+", "-", "*", "/", "(", ")", "[", "]", "{", "}", ",", ":", ".", "?", "'",
];

const KEYWORDS: &[&str] = &[
    "true",
    "false",
    "null",
    "and",
    "or",
    "if",
    "then",
    "else",
    "for",
    "in",
    "return",
    "some",
    "every",
    "satisfies",
    "between",
    "instance",
    "function",
    "external",
];

fn name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$' || (c as u32 > 0x7F && !c.is_whitespace() && c != '\u{feff}')
}

fn name_part(c: char) -> bool {
    name_start(c) || c.is_numeric()
}

fn unescape(body: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                let code = u32::from_str_radix(&hex, 16).map_err(|_| format!("'\\u{hex}' is not a character"))?;
                // Two halves of one character above U+FFFF may follow each other.
                if (0xD800..0xDC00).contains(&code) {
                    let rest: String = chars.clone().take(6).collect();
                    if let Some(low) = rest.strip_prefix("\\u").and_then(|h| u32::from_str_radix(h, 16).ok())
                        && (0xDC00..0xE000).contains(&low)
                    {
                        chars.by_ref().take(6).for_each(drop);
                        let joined = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                        out.push(char::from_u32(joined).ok_or("a text has a character that does not exist")?);
                        continue;
                    }
                }
                out.push(char::from_u32(code).ok_or("a text has a character that does not exist")?);
            }
            Some('U') => {
                let hex: String = chars.by_ref().take(6).collect();
                let code = u32::from_str_radix(&hex, 16).map_err(|_| format!("'\\U{hex}' is not a character"))?;
                out.push(char::from_u32(code).ok_or("a text has a character that does not exist")?);
            }
            Some(c @ ('"' | '\'' | '\\')) => out.push(c),
            // Anything else is left as written: a pattern such as "\d+" keeps its backslash.
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => return Err("a text ends with a lone '\\'".into()),
        }
    }
    Ok(out)
}

fn tokenize(src: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let at = |i: usize| chars.get(i).map(|(_, c)| *c);
    let offset = |i: usize| chars.get(i).map(|(o, _)| *o).unwrap_or(src.len());
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(c) = at(i) {
        let start = offset(i);
        if c.is_whitespace() || c == '\u{feff}' {
            i += 1;
        } else if c == '/' && at(i + 1) == Some('/') {
            while at(i).is_some_and(|c| c != '\n') {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == Some('*') {
            i += 2;
            loop {
                match (at(i), at(i + 1)) {
                    (Some('*'), Some('/')) => break,
                    (None, _) => return Err("a comment is opened with '/*' and never closed".into()),
                    _ => i += 1,
                }
            }
            i += 2;
        } else if c.is_ascii_digit() || (c == '.' && at(i + 1).is_some_and(|d| d.is_ascii_digit()) && at(i + 1) != Some('.')) {
            let from = i;
            while at(i).is_some_and(|d| d.is_ascii_digit()) {
                i += 1;
            }
            if at(i) == Some('.') && at(i + 1).is_some_and(|d| d.is_ascii_digit()) {
                i += 1;
                while at(i).is_some_and(|d| d.is_ascii_digit()) {
                    i += 1;
                }
            }
            if matches!(at(i), Some('e' | 'E')) {
                let mut j = i + 1;
                if matches!(at(j), Some('+' | '-')) {
                    j += 1;
                }
                if at(j).is_some_and(|d| d.is_ascii_digit()) {
                    while at(j).is_some_and(|d| d.is_ascii_digit()) {
                        j += 1;
                    }
                    i = j;
                }
            }
            let text = &src[offset(from)..offset(i)];
            out.push(Token {
                tok: Tok::Num(Number::parse(text).ok_or_else(|| format!("'{text}' is not a number"))?),
                start,
                end: offset(i),
            });
        } else if c == '"' || (c == '@' && at(i + 1) == Some('"')) {
            let literal = c == '@';
            i += if literal { 2 } else { 1 };
            let from = i;
            loop {
                match at(i) {
                    None => return Err("a text is missing its closing quote".into()),
                    Some('"') => break,
                    Some('\\') => i += 2,
                    Some(_) => i += 1,
                }
            }
            let body = unescape(&src[offset(from)..offset(i)])?;
            i += 1;
            out.push(Token { tok: if literal { Tok::At(body) } else { Tok::Str(body) }, start, end: offset(i) });
        } else if name_start(c) {
            let from = i;
            while at(i).is_some_and(name_part) {
                i += 1;
            }
            out.push(Token { tok: Tok::Word(src[offset(from)..offset(i)].to_string()), start, end: offset(i) });
        } else {
            let rest = &src[start..];
            let Some(sym) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) else {
                return Err(match c {
                    '&' | '|' => "write 'and' and 'or' in words".to_string(),
                    '!' => "write 'not(...)' to say that something is not so, and '!=' for 'is not equal to'".to_string(),
                    _ => format!("'{c}' is not expected here"),
                });
            };
            i += sym.len();
            out.push(Token { tok: Tok::Sym(sym), start, end: offset(i) });
        }
    }
    Ok(out)
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

const TYPE_NAMES: &[(&str, Type)] = &[
    ("days and time duration", Type::Days),
    ("years and months duration", Type::Months),
    ("day time duration", Type::Days),
    ("year month duration", Type::Months),
    ("date and time", Type::DateTime),
    ("date time", Type::DateTime),
    ("dateTime", Type::DateTime),
    ("dayTimeDuration", Type::Days),
    ("yearMonthDuration", Type::Months),
    ("number", Type::Number),
    ("string", Type::String),
    ("boolean", Type::Boolean),
    ("date", Type::Date),
    ("time", Type::Time),
    ("Any", Type::Any),
    ("Null", Type::Null),
];

/// The type a name such as `number` or `date and time` stands for; anything else is a type
/// defined elsewhere.
pub fn type_by_name(name: &str) -> Type {
    let name = squeeze(name);
    let bare = name.strip_prefix("feel:").or_else(|| name.strip_prefix("feel.")).unwrap_or(&name);
    TYPE_NAMES.iter().find(|(n, _)| *n == bare).map(|(_, t)| t.clone()).unwrap_or(Type::Named(name.clone()))
}

pub struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    pos: usize,
    known: &'a HashSet<String>,
    /// Names with spaces that the expression itself brings in (`for my item in ...`).
    locals: Vec<String>,
    saw_input: bool,
    depth: usize,
    /// Inside the upper end of a range, where a '[' may close the range instead of opening a filter.
    range_depth: usize,
}

type Parsed<T> = Result<T, String>;

impl<'a> Parser<'a> {
    pub fn new(src: &'a str, known: &'a HashSet<String>) -> Parsed<Parser<'a>> {
        Ok(Parser { src, toks: tokenize(src)?, pos: 0, known, locals: Vec::new(), saw_input: false, depth: 0, range_depth: 0 })
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|t| &t.tok)
    }

    fn peek_at(&self, ahead: usize) -> Option<&Tok> {
        self.toks.get(self.pos + ahead).map(|t| &t.tok)
    }

    fn sym(&mut self, wanted: &str) -> bool {
        let found = matches!(self.peek(), Some(Tok::Sym(s)) if *s == wanted);
        if found {
            self.pos += 1;
        }
        found
    }

    fn is_word(&self, wanted: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(w)) if w == wanted)
    }

    fn word(&mut self, wanted: &str) -> bool {
        let found = self.is_word(wanted);
        if found {
            self.pos += 1;
        }
        found
    }

    fn found(&self) -> String {
        match self.peek() {
            None => "the expression ends too early".into(),
            Some(Tok::Num(_) | Tok::Str(_) | Tok::At(_)) => "two values follow each other without an operator".into(),
            Some(Tok::Word(w)) => format!("'{w}' is not expected here"),
            Some(Tok::Sym(s)) => format!("'{s}' is not expected here"),
        }
    }

    fn expect_sym(&mut self, wanted: &str) -> Parsed<()> {
        if self.sym(wanted) {
            return Ok(());
        }
        Err(match self.peek() {
            None => format!("a '{wanted}' is missing"),
            _ => format!("a '{wanted}' is missing: {}", self.found()),
        })
    }

    fn expect_word(&mut self, wanted: &str) -> Parsed<()> {
        if self.word(wanted) {
            return Ok(());
        }
        Err(match self.peek() {
            None => format!("'{wanted}' is missing"),
            _ => format!("'{wanted}' is missing: {}", self.found()),
        })
    }

    pub fn end(&self) -> Parsed<()> {
        if self.pos < self.toks.len() { Err(self.found()) } else { Ok(()) }
    }

    fn text(&self, from: usize, to: usize) -> String {
        squeeze(&self.src[self.toks[from].start..self.toks[to - 1].end])
    }

    /// The name that starts at the current word: the longest known name, or else the words that
    /// follow each other.
    fn name(&mut self) -> String {
        let from = self.pos;
        let most = (from + 16).min(self.toks.len());
        for to in (from + 2..=most).rev() {
            let candidate = self.text(from, to);
            if self.known.contains(&candidate) || self.locals.contains(&candidate) || super::builtins::is_spaced_name(&candidate)
            {
                self.pos = to;
                return candidate;
            }
        }
        self.pos += 1;
        while let Some(Tok::Word(w)) = self.peek() {
            if KEYWORDS.contains(&w.as_str()) {
                break;
            }
            self.pos += 1;
        }
        self.text(from, self.pos)
    }

    /// A name that is being introduced, up to one of the tokens that end it.
    fn declared(&mut self, ends: &[Tok]) -> Parsed<String> {
        let from = self.pos;
        while self.peek().is_some_and(|t| !ends.contains(t)) {
            self.pos += 1;
        }
        if self.pos == from {
            return Err(match self.peek() {
                None => "a name is missing at the end".into(),
                _ => format!("a name is missing: {}", self.found()),
            });
        }
        let name = self.text(from, self.pos);
        if self.pos - from > 1 {
            self.locals.push(name.clone());
        }
        Ok(name)
    }

    pub fn expression(&mut self) -> Parsed<Expr> {
        self.depth += 1;
        if self.depth > 200 {
            return Err("the expression is nested too deeply".into());
        }
        let out = self.or();
        self.depth -= 1;
        out
    }

    fn or(&mut self) -> Parsed<Expr> {
        let mut left = self.and()?;
        while self.word("or") {
            left = Expr::Binary(Op::Or, Box::new(left), Box::new(self.and()?));
        }
        Ok(left)
    }

    fn and(&mut self) -> Parsed<Expr> {
        let mut left = self.comparison()?;
        while self.word("and") {
            left = Expr::Binary(Op::And, Box::new(left), Box::new(self.comparison()?));
        }
        Ok(left)
    }

    fn comparison_op(&mut self) -> Option<Op> {
        let op = match self.peek()? {
            Tok::Sym("=") => Op::Eq,
            Tok::Sym("!=") => Op::Ne,
            Tok::Sym("<") => Op::Lt,
            Tok::Sym("<=") => Op::Le,
            Tok::Sym(">") => Op::Gt,
            Tok::Sym(">=") => Op::Ge,
            _ => return None,
        };
        self.pos += 1;
        Some(op)
    }

    fn comparison(&mut self) -> Parsed<Expr> {
        let mut left = self.sum()?;
        loop {
            if let Some(op) = self.comparison_op() {
                left = Expr::Binary(op, Box::new(left), Box::new(self.sum()?));
            } else if self.word("between") {
                let low = self.sum()?;
                self.expect_word("and")?;
                left = Expr::Between(Box::new(left), Box::new(low), Box::new(self.sum()?));
            } else if self.word("in") {
                left = Expr::In(Box::new(left), self.tests_after_in()?);
            } else if self.is_word("instance") && matches!(self.peek_at(1), Some(Tok::Word(w)) if w == "of") {
                self.pos += 2;
                left = Expr::InstanceOf(Box::new(left), self.type_()?);
            } else {
                return Ok(left);
            }
        }
    }

    fn tests_after_in(&mut self) -> Parsed<Vec<Test>> {
        if matches!(self.peek(), Some(Tok::Sym("("))) {
            let (saved, locals) = (self.pos, self.locals.len());
            self.pos += 1;
            if let Ok(tests) = self.test_list(")") {
                return Ok(tests);
            }
            self.pos = saved;
            self.locals.truncate(locals);
        }
        Ok(vec![self.test(false)?])
    }

    /// One test: `-`, a comparison without its left side, or a value to be matched.
    fn test(&mut self, whole: bool) -> Parsed<Test> {
        if matches!(self.peek(), Some(Tok::Sym("-"))) && matches!(self.peek_at(1), None | Some(Tok::Sym("," | ")"))) {
            self.pos += 1;
            return Ok(Test::Any);
        }
        if let Some(op) = self.comparison_op() {
            return Ok(Test::Cmp(op, self.sum()?));
        }
        let before = std::mem::replace(&mut self.saw_input, false);
        let expr = if whole { self.expression()? } else { self.sum()? };
        let uses_input = self.saw_input;
        self.saw_input = before || uses_input;
        Ok(Test::Expr { expr, uses_input })
    }

    fn test_list(&mut self, close: &str) -> Parsed<Vec<Test>> {
        let mut tests = vec![self.test(true)?];
        while self.sym(",") {
            tests.push(self.test(true)?);
        }
        self.expect_sym(close)?;
        Ok(tests)
    }

    /// The tests of one cell of a decision table: `-`, `not(...)`, or tests separated by commas.
    pub fn unary_tests(&mut self) -> Parsed<Tests> {
        if self.toks.is_empty() {
            return Ok(Tests { negated: false, tests: vec![Test::Any] });
        }
        if self.is_word("not") && matches!(self.peek_at(1), Some(Tok::Sym("("))) && self.closes_at_end(1) {
            self.pos += 2;
            let tests = self.test_list(")")?;
            self.end()?;
            return Ok(Tests { negated: true, tests });
        }
        let mut tests = vec![self.test(true)?];
        while self.sym(",") {
            tests.push(self.test(true)?);
        }
        self.end()?;
        Ok(Tests { negated: false, tests })
    }

    /// Whether the bracket opened at token `open` (counted from here) closes on the last token.
    fn closes_at_end(&self, open: usize) -> bool {
        let mut depth = 0;
        for (i, t) in self.toks.iter().enumerate().skip(self.pos + open) {
            match t.tok {
                Tok::Sym("(") => depth += 1,
                Tok::Sym(")") => {
                    depth -= 1;
                    if depth == 0 {
                        return i == self.toks.len() - 1;
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn sum(&mut self) -> Parsed<Expr> {
        let mut left = self.product()?;
        loop {
            let op = if self.sym("+") {
                Op::Add
            } else if self.sym("-") {
                Op::Sub
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), Box::new(self.product()?));
        }
    }

    fn product(&mut self) -> Parsed<Expr> {
        let mut left = self.exponent()?;
        loop {
            let op = if self.sym("*") {
                Op::Mul
            } else if self.sym("/") {
                Op::Div
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), Box::new(self.exponent()?));
        }
    }

    fn exponent(&mut self) -> Parsed<Expr> {
        let mut left = self.unary()?;
        while self.sym("**") {
            left = Expr::Binary(Op::Pow, Box::new(left), Box::new(self.unary()?));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Parsed<Expr> {
        if self.sym("-") {
            self.depth += 1;
            if self.depth > 200 {
                return Err("the expression is nested too deeply".into());
            }
            let inner = self.unary()?;
            self.depth -= 1;
            return Ok(match inner {
                Expr::Lit(Value::Num(n)) => Expr::Lit(Value::Num(n.neg())),
                other => Expr::Neg(Box::new(other)),
            });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Parsed<Expr> {
        let mut left = self.primary()?;
        loop {
            if self.sym(".") {
                match self.peek() {
                    Some(Tok::Word(_)) => left = Expr::Path(Box::new(left), self.name()),
                    Some(Tok::Str(s)) => {
                        left = Expr::Path(Box::new(left), s.clone());
                        self.pos += 1;
                    }
                    _ => return Err("a name is expected after '.'".into()),
                }
            } else if matches!(self.peek(), Some(Tok::Sym("["))) {
                // After a range that closes with '[' (as in `]1..5[`) no filter follows.
                let (saved, locals, saw) = (self.pos, self.locals.len(), self.saw_input);
                self.pos += 1;
                match self.expression().and_then(|inner| self.expect_sym("]").map(|_| inner)) {
                    Ok(inner) => left = Expr::Filter(Box::new(left), Box::new(inner)),
                    Err(problem) => {
                        self.pos = saved;
                        self.locals.truncate(locals);
                        self.saw_input = saw;
                        if self.range_depth == 0 {
                            return Err(problem);
                        }
                        return Ok(left);
                    }
                }
            } else if self.sym("(") {
                left = Expr::Call(Box::new(left), self.arguments()?);
            } else {
                return Ok(left);
            }
        }
    }

    fn arguments(&mut self) -> Parsed<Args> {
        if self.sym(")") {
            return Ok(Args::Positional(Vec::new()));
        }
        let mut ahead = 0;
        while matches!(self.peek_at(ahead), Some(Tok::Word(_))) {
            ahead += 1;
        }
        if ahead > 0 && matches!(self.peek_at(ahead), Some(Tok::Sym(":"))) {
            let mut named = Vec::new();
            loop {
                let from = self.pos;
                while matches!(self.peek(), Some(Tok::Word(_))) {
                    self.pos += 1;
                }
                if self.pos == from {
                    return Err(format!("the name of an argument is missing: {}", self.found()));
                }
                let name = self.text(from, self.pos);
                self.expect_sym(":")?;
                named.push((name, self.expression()?));
                if !self.sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            return Ok(Args::Named(named));
        }
        let mut args = vec![self.expression()?];
        while self.sym(",") {
            args.push(self.expression()?);
        }
        self.expect_sym(")")?;
        Ok(Args::Positional(args))
    }

    fn range_end(&mut self, low: Expr, low_in: bool) -> Parsed<Expr> {
        self.range_depth += 1;
        let high = self.sum();
        self.range_depth -= 1;
        let high = high?;
        let high_in = if self.sym("]") {
            true
        } else if self.sym(")") || self.sym("[") {
            false
        } else {
            return Err(match self.peek() {
                None => "a range is not closed: a ']' or a ')' is missing".into(),
                _ => format!("a range is not closed: {}", self.found()),
            });
        };
        Ok(Expr::Range { low: Box::new(low), high: Box::new(high), low_in, high_in })
    }

    fn iterators(&mut self, end: &str) -> Parsed<Vec<(String, Iter)>> {
        let mut iters = Vec::new();
        loop {
            let name = self.declared(&[Tok::Word("in".into())])?;
            self.expect_word("in")?;
            let first = self.expression()?;
            let iter = if self.sym("..") { Iter::Range(first, self.expression()?) } else { Iter::List(first) };
            iters.push((name, iter));
            if !self.sym(",") {
                break;
            }
        }
        self.expect_word(end)?;
        Ok(iters)
    }

    fn primary(&mut self) -> Parsed<Expr> {
        let Some(token) = self.peek().cloned() else { return Err("the expression ends too early".into()) };
        match token {
            Tok::Num(n) => {
                self.pos += 1;
                Ok(Expr::Lit(Value::Num(n)))
            }
            Tok::Str(s) => {
                self.pos += 1;
                Ok(Expr::Lit(Value::Str(s)))
            }
            Tok::At(text) => {
                self.pos += 1;
                parse_temporal(&text).map(Expr::Lit).ok_or_else(|| format!("@\"{text}\" is not a date, a time or a duration"))
            }
            Tok::Sym("?") => {
                self.pos += 1;
                self.saw_input = true;
                Ok(Expr::Input)
            }
            Tok::Sym("(") => {
                self.pos += 1;
                let first = self.expression()?;
                if self.sym("..") {
                    return self.range_end(first, false);
                }
                self.expect_sym(")")?;
                Ok(first)
            }
            Tok::Sym("[") => {
                self.pos += 1;
                if self.sym("]") {
                    return Ok(Expr::List(Vec::new()));
                }
                let first = self.expression()?;
                if self.sym("..") {
                    return self.range_end(first, true);
                }
                let mut items = vec![first];
                while self.sym(",") {
                    items.push(self.expression()?);
                }
                if !self.sym("]") {
                    return Err(match self.peek() {
                        None => "a ']' is missing at the end of a list".into(),
                        _ => format!("a ',' or a ']' is missing in a list: {}", self.found()),
                    });
                }
                Ok(Expr::List(items))
            }
            Tok::Sym("]") => {
                self.pos += 1;
                let low = self.sum()?;
                self.expect_sym("..")?;
                self.range_end(low, false)
            }
            Tok::Sym("{") => {
                self.pos += 1;
                let mut entries = Vec::new();
                if self.sym("}") {
                    return Ok(Expr::Context(entries));
                }
                let locals = self.locals.len();
                loop {
                    let key = match self.peek().cloned() {
                        Some(Tok::Str(s)) if matches!(self.peek_at(1), Some(Tok::Sym(":"))) => {
                            self.pos += 1;
                            if s.contains(' ') {
                                self.locals.push(squeeze(&s));
                            }
                            s
                        }
                        _ => self.declared(&[Tok::Sym(":")])?,
                    };
                    self.expect_sym(":")?;
                    entries.push((key, self.expression()?));
                    if !self.sym(",") {
                        break;
                    }
                }
                self.locals.truncate(locals);
                if !self.sym("}") {
                    return Err(match self.peek() {
                        None => "a '}' is missing at the end of a context".into(),
                        _ => format!("a ',' or a '}}' is missing in a context: {}", self.found()),
                    });
                }
                Ok(Expr::Context(entries))
            }
            Tok::Sym(s @ ("<" | "<=" | ">" | ">=" | "=" | "!=")) => {
                self.pos += 1;
                let op = match s {
                    "<" => Op::Lt,
                    "<=" => Op::Le,
                    ">" => Op::Gt,
                    ">=" => Op::Ge,
                    "=" => Op::Eq,
                    _ => Op::Ne,
                };
                Ok(Expr::Open(op, Box::new(self.sum()?)))
            }
            // An apostrophe is part of a name (`Student's name`) and nothing else.
            Tok::Sym("'") => Err("text is written in double quotes: \"...\"".into()),
            Tok::Sym(_) => Err(self.found()),
            Tok::Word(word) => match word.as_str() {
                "true" => {
                    self.pos += 1;
                    Ok(Expr::Lit(Value::Bool(true)))
                }
                "false" => {
                    self.pos += 1;
                    Ok(Expr::Lit(Value::Bool(false)))
                }
                "null" => {
                    self.pos += 1;
                    Ok(Expr::Lit(Value::Null))
                }
                "if" => {
                    self.pos += 1;
                    let condition = self.expression()?;
                    self.expect_word("then")?;
                    let then = self.expression()?;
                    self.expect_word("else")?;
                    Ok(Expr::If(Box::new(condition), Box::new(then), Box::new(self.expression()?)))
                }
                "for" => {
                    self.pos += 1;
                    let locals = self.locals.len();
                    let iters = self.iterators("return")?;
                    let body = self.expression()?;
                    self.locals.truncate(locals);
                    Ok(Expr::For(iters, Box::new(body)))
                }
                "some" | "every" => {
                    self.pos += 1;
                    let locals = self.locals.len();
                    let iters = self.iterators("satisfies")?;
                    let condition = self.expression()?;
                    self.locals.truncate(locals);
                    Ok(Expr::Quantified { every: word == "every", iters, condition: Box::new(condition) })
                }
                "function" if matches!(self.peek_at(1), Some(Tok::Sym("("))) => {
                    self.pos += 2;
                    let locals = self.locals.len();
                    let mut params = Vec::new();
                    if !self.sym(")") {
                        loop {
                            let name = self.declared(&[Tok::Sym(","), Tok::Sym(")"), Tok::Sym(":")])?;
                            let kind = if self.sym(":") { Some(self.type_()?) } else { None };
                            params.push((name, kind));
                            if !self.sym(",") {
                                break;
                            }
                        }
                        self.expect_sym(")")?;
                    }
                    let external = self.word("external");
                    let body = self.expression()?;
                    self.locals.truncate(locals);
                    Ok(Expr::Function { params, body: Rc::new(body), external })
                }
                "and" | "or" | "then" | "else" | "return" | "satisfies" | "in" | "between" => Err(self.found()),
                _ => Ok(Expr::Name(self.name())),
            },
        }
    }

    pub fn type_(&mut self) -> Parsed<Type> {
        let generic = |p: &Parser, word: &str| p.is_word(word) && matches!(p.peek_at(1), Some(Tok::Sym("<")));
        if generic(self, "list") || generic(self, "range") {
            let list = self.is_word("list");
            self.pos += 2;
            let inner = self.type_()?;
            self.expect_sym(">")?;
            return Ok(if list { Type::List(Box::new(inner)) } else { Type::Range(Box::new(inner)) });
        }
        if generic(self, "context") {
            self.pos += 2;
            let mut entries = Vec::new();
            loop {
                let name = self.declared(&[Tok::Sym(":")])?;
                self.locals.pop_if(|l| *l == name);
                self.expect_sym(":")?;
                entries.push((name, self.type_()?));
                if !self.sym(",") {
                    break;
                }
            }
            self.expect_sym(">")?;
            return Ok(Type::Context(entries));
        }
        if generic(self, "function") {
            self.pos += 2;
            if !self.sym(">") {
                loop {
                    self.type_()?;
                    if !self.sym(",") {
                        break;
                    }
                }
                self.expect_sym(">")?;
            }
            self.expect_sym("->")?;
            self.type_()?;
            return Ok(Type::Function);
        }
        let from = self.pos;
        let mut words = 0;
        while matches!(self.peek_at(words), Some(Tok::Word(_))) {
            words += 1;
        }
        if words == 0 {
            return Err(match self.peek() {
                None => "the name of a type is missing at the end".into(),
                _ => format!("the name of a type is missing: {}", self.found()),
            });
        }
        for take in (1..=words.min(4)).rev() {
            let candidate = self.text(from, from + take);
            if let Some((_, found)) = TYPE_NAMES.iter().find(|(n, _)| *n == candidate) {
                self.pos = from + take;
                return Ok(found.clone());
            }
        }
        // A type defined elsewhere, possibly with a prefix: `tns.tLoan`.
        self.pos += 1;
        while matches!(self.peek(), Some(Tok::Sym("."))) && matches!(self.peek_at(1), Some(Tok::Word(_))) {
            self.pos += 2;
        }
        Ok(Type::Named(self.text(from, self.pos)))
    }
}
