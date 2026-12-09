//! Runs the public DMN Technology Compatibility Kit (github.com/dmn-tck/tck) against
//! `tracegate::dmn` and `tracegate::feel`: every test case of compliance levels 2 and 3.
//!
//! The kit is a git submodule of this repository, `third_party/dmn-tck`, pinned to the commit
//! the floors below were counted on:
//!
//! ```text
//! git submodule update --init --depth 1 third_party/dmn-tck
//! cargo test --test dmn_tck -- --nocapture
//! ```
//!
//! `DMN_TCK_DIR=/path/to/tck` runs another checkout instead. When the submodule has not been
//! fetched (its folder is empty) the test fails and says how to fetch it; `DMN_TCK_SKIP=1` is
//! for a machine that cannot. It prints how many cases pass per level and which fail, and fails
//! when fewer pass than the floors below. `DMN_TCK_VERBOSE=1` prints every failing case with
//! what was expected and what came; `DMN_TCK_ONLY=0085` runs only the folders with that text in
//! their name; `DMN_TCK_EXACT=1` compares numbers digit for digit.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::Value as Json;
use tracegate::feel::{self, Scope, Value};

/// How many cases passed when this was last looked at. A run below these fails.
const FLOOR_LEVEL_2: usize = 116;
const FLOOR_LEVEL_3: usize = 3321;

type Xml<'a, 'i> = roxmltree::Node<'a, 'i>;

fn elements<'a, 'i>(x: Xml<'a, 'i>) -> impl Iterator<Item = Xml<'a, 'i>> {
    x.children().filter(|c| c.is_element())
}

fn child<'a, 'i>(x: Xml<'a, 'i>, name: &str) -> Option<Xml<'a, 'i>> {
    elements(x).find(|c| c.tag_name().name() == name)
}

fn attr<'a>(x: Xml<'a, '_>, name: &str) -> &'a str {
    x.attributes().find(|a| a.name() == name).map(|a| a.value()).unwrap_or_default()
}

fn call(name: &'static str, text: &str) -> Value {
    feel::apply(&feel::Func::Builtin(name), &[Value::Str(text.to_string())])
}

/// A value as a test file writes it: `<value>`, `<list>` of `<item>`, or `<component>`s.
fn read_value(x: Xml) -> Value {
    if let Some(list) = child(x, "list") {
        if attr(list, "nil") == "true" {
            return Value::Null;
        }
        return Value::List(elements(list).filter(|c| c.tag_name().name() == "item").map(read_value).collect());
    }
    let components: Vec<Xml> = elements(x).filter(|c| c.tag_name().name() == "component").collect();
    if !components.is_empty() {
        return Value::Ctx(components.into_iter().map(|c| (attr(c, "name").to_string(), read_value(c))).collect());
    }
    let Some(value) = child(x, "value") else { return Value::Null };
    if attr(value, "nil") == "true" {
        return Value::Null;
    }
    let text = value.text().unwrap_or_default();
    let kind = attr(value, "type");
    match kind.rsplit(':').next().unwrap_or_default() {
        "string" => Value::Str(text.to_string()),
        "boolean" => Value::Bool(text.trim() == "true"),
        "decimal" | "double" | "float" | "integer" | "int" | "long" => {
            feel::Number::parse(text.trim()).map(Value::Num).unwrap_or(Value::Null)
        }
        "date" => call("date", text.trim()),
        "time" => call("time", text.trim()),
        "dateTime" => call("date and time", text.trim()),
        "duration" | "dayTimeDuration" | "yearMonthDuration" => call("duration", text.trim()),
        _ => match text.trim() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            other => feel::Number::parse(other).map(Value::Num).unwrap_or_else(|| Value::Str(text.to_string())),
        },
    }
}

/// Whether what came is what was expected. Two numbers are the same when they differ by less
/// than 0.00000001: that is the rule of the kit's own runners (`NUMBER_COMPARISON_PRECISION`),
/// which the kit needs because it writes results such as `exp(4)` to eight decimals.
/// `DMN_TCK_EXACT=1` asks for the very same number instead.
fn close(expected: &Value, got: &Value) -> bool {
    match (expected, got) {
        (Value::Num(a), Value::Num(b)) if std::env::var("DMN_TCK_EXACT").is_ok() => a == b,
        (Value::Num(a), Value::Num(b)) => {
            let tolerance = feel::Number::parse("0.00000001").expect("a number");
            a.sub(b).is_some_and(|off| off.abs().order(&tolerance) == std::cmp::Ordering::Less)
        }
        (Value::List(a), Value::List(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| close(x, y)),
        (Value::Ctx(a), Value::Ctx(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.iter().any(|(key, other)| key == k && close(v, other)))
        }
        (Value::Null, Value::Null) => true,
        (a, b) => feel::equal(a, b) == Some(true) && a.to_text() == b.to_text(),
    }
}

#[derive(Default)]
struct Tally {
    passed: usize,
    failed: usize,
    /// Failing cases by the folder of their model.
    failures: BTreeMap<String, Vec<String>>,
}

fn run_file(test: &Path, tally: &mut Tally, verbose: bool) {
    let folder = test.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let file = test.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let text = std::fs::read_to_string(test).unwrap_or_default();
    let Ok(doc) = roxmltree::Document::parse(&text) else {
        tally.failed += 1;
        tally.failures.entry(folder).or_default().push(format!("{file}: not readable"));
        return;
    };
    let root = doc.root_element();
    let model_name = child(root, "modelName").and_then(|m| m.text()).unwrap_or_default().trim().to_string();
    // The files of the folder are what a store of DMN files would hold: each is read as it would
    // be imported and kept by its namespace. The model under test finds what it imports there,
    // with the same `link` the product uses on its own store.
    let store = store_of(test.parent().unwrap_or(Path::new(".")));
    let model = std::fs::read_to_string(test.with_file_name(&model_name))
        .map_err(|e| e.to_string())
        .and_then(|xml| tracegate::dmn::import(&xml).map(|(model, _)| model))
        .map(|model| tracegate::dmn::link(&model, &|namespace| store.get(namespace).cloned()));
    // Something of an imported file is named as the product names it: under the names of the
    // imports that lead to that file.
    let path_to = |namespace: &str| -> Vec<String> {
        match (&model, namespace) {
            (Ok(model), namespace) if !namespace.is_empty() => tracegate::dmn::import_path(model, namespace).unwrap_or_default(),
            _ => Vec::new(),
        }
    };
    for case in elements(root).filter(|c| c.tag_name().name() == "testCase") {
        let id = attr(case, "id");
        let mut given: Vec<(String, Value)> = Vec::new();
        for input in elements(case).filter(|c| c.tag_name().name() == "inputNode") {
            put(&mut given, &path_to(attr(input, "namespace")), attr(input, "name"), read_value(input));
        }
        let scope = Scope::new().with_entries(&given);
        let invocable = attr(case, "invocableName");
        let mut problems = Vec::new();
        for result in elements(case).filter(|c| c.tag_name().name() == "resultNode") {
            let mut path = path_to(attr(result, "namespace"));
            path.push(attr(result, "name").to_string());
            let name = path.join(".");
            let name = name.as_str();
            let expected = child(result, "expected").map(read_value).unwrap_or(Value::Null);
            let got = match &model {
                Err(problem) => Err(format!("the model could not be read: {problem}")),
                Ok(model) if invocable.is_empty() => tracegate::dmn::evaluate_in(model, name, &scope),
                Ok(model) => tracegate::dmn::evaluate_in(model, invocable, &scope).map(|v| match v {
                    // A decision service with several output decisions gives them by name.
                    Value::Ctx(entries) if several_outputs(model, invocable) => {
                        entries.into_iter().find(|(k, _)| k == name).map(|(_, v)| v).unwrap_or(Value::Null)
                    }
                    other => other,
                }),
            };
            // Where the kit expects an error, FEEL's answer is null.
            let got = got.unwrap_or(Value::Null);
            if !close(&expected, &got) {
                problems.push(format!("{name}: expected {}, got {}", expected.to_json(), got.to_json()));
            }
        }
        if problems.is_empty() {
            tally.passed += 1;
        } else {
            tally.failed += 1;
            if verbose {
                println!("FAIL {folder}/{file} #{id}\n     {}", problems.join("\n     "));
            }
            tally.failures.entry(folder.clone()).or_default().push(id.to_string());
        }
    }
}

/// Every DMN file of a folder as it would be kept after being imported: by its namespace.
fn store_of(folder: &Path) -> HashMap<String, Json> {
    let mut store = HashMap::new();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "dmn")
            && let Ok(xml) = std::fs::read_to_string(&path)
            && let Ok((model, _)) = tracegate::dmn::import(&xml)
            && let Some(namespace) = model["namespace"].as_str().filter(|n| !n.is_empty())
        {
            store.insert(namespace.to_string(), model);
        }
    }
    store
}

/// Puts a value into nested contexts: under `path`, as `name`.
fn put(entries: &mut Vec<(String, Value)>, path: &[String], name: &str, value: Value) {
    let Some((first, rest)) = path.split_first() else {
        entries.push((name.to_string(), value));
        return;
    };
    if !entries.iter().any(|(k, v)| k == first && matches!(v, Value::Ctx(_))) {
        entries.push((first.clone(), Value::Ctx(Vec::new())));
    }
    if let Some((_, Value::Ctx(inner))) = entries.iter_mut().find(|(k, v)| k == first && matches!(v, Value::Ctx(_))) {
        put(inner, rest, name, value);
    }
}

fn several_outputs(model: &Json, service: &str) -> bool {
    model["services"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["name"] == service || s["id"] == service)
        .is_some_and(|s| s["outputs"].as_array().is_some_and(|o| o.len() > 1))
}

fn run_level(root: &Path, level: &str, verbose: bool) -> Tally {
    let mut tally = Tally::default();
    let mut folders: Vec<PathBuf> = std::fs::read_dir(root.join(level))
        .map(|dir| dir.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default();
    folders.sort();
    // DMN_TCK_ONLY=0085 runs only the folders whose name contains that text.
    if let Ok(only) = std::env::var("DMN_TCK_ONLY") {
        folders.retain(|f| f.file_name().is_some_and(|n| n.to_string_lossy().contains(&only)));
    }
    for folder in folders {
        if std::env::var("DMN_TCK_TRACE").is_ok() {
            eprintln!("{}", folder.display());
        }
        let mut tests: Vec<PathBuf> = std::fs::read_dir(&folder)
            .map(|dir| {
                dir.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| {
                        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                        name.ends_with(".xml") && name.contains("-test-")
                    })
                    .collect()
            })
            .unwrap_or_default();
        tests.sort();
        for test in tests {
            run_file(&test, &mut tally, verbose);
        }
    }
    tally
}

#[test]
fn dmn_tck() {
    if std::env::var("DMN_TCK_SKIP").is_ok() {
        println!("DMN_TCK_SKIP is set: the DMN compatibility kit is NOT run");
        return;
    }
    // The kit as this repository pins it, unless another checkout is named.
    let mut root = match std::env::var("DMN_TCK_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => Path::new(env!("CARGO_MANIFEST_DIR")).join("../third_party/dmn-tck"),
    };
    if root.join("TestCases").is_dir() {
        root = root.join("TestCases");
    }
    assert!(
        root.join("compliance-level-2").is_dir(),
        "the DMN compatibility kit is not at {}: fetch it with `git submodule update --init --depth 1 third_party/dmn-tck`, \
         name another checkout with DMN_TCK_DIR, or set DMN_TCK_SKIP=1 to leave it out",
        root.display()
    );
    let verbose = std::env::var("DMN_TCK_VERBOSE").is_ok();
    let mut totals = Vec::new();
    for level in ["compliance-level-2", "compliance-level-3"] {
        let tally = run_level(&root, level, verbose);
        println!("{level}: {} of {} cases pass", tally.passed, tally.passed + tally.failed);
        for (folder, cases) in &tally.failures {
            println!("  {folder}: {} failing ({})", cases.len(), cases.join(" "));
        }
        totals.push(tally.passed);
    }
    if std::env::var("DMN_TCK_ONLY").is_ok() {
        return;
    }
    assert!(totals[0] >= FLOOR_LEVEL_2, "compliance level 2: {} cases pass, {FLOOR_LEVEL_2} did before", totals[0]);
    assert!(totals[1] >= FLOOR_LEVEL_3, "compliance level 3: {} cases pass, {FLOOR_LEVEL_3} did before", totals[1]);
}
