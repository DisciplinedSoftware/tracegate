//! BPMN 2.0 XML interchange.
//!
//! Import reads the semantic model and the diagram (BPMNDI) of files produced
//! by Camunda Modeler, bpmn.io and similar tools. Export writes a file those
//! tools open. Tracegate-only information (VSM kinds, trigger, auto-complete,
//! extra data) travels in attributes of the `tracegate` namespace, so a file
//! exported and imported again comes back unchanged.
//!
//! What makes a process execute is written twice: as the standard BPMN element
//! where BPMN has one (boundary events, event definitions with their messages,
//! signals, errors and escalations, loop characteristics, called elements,
//! scripts, nested sub-processes, event sub-processes, transactions, ad-hoc
//! sub-processes, complex gateways, timer dates and cycles, events with several
//! definitions, receive tasks and event-based gateways that create the item),
//! for other tools; and in full in `tracegate:data`, for a lossless round trip.
//! On import the standard elements are read first and `tracegate:data`, when
//! present, has the last word. A file from another tool has no
//! `tracegate:data`, so there the standard elements are all there is.
//!
//! From files of other tools three more things are read into what executes: an
//! event definition written once and referred to by its id (`eventDefinitionRef`)
//! counts as one written in the event; `camunda:in` and `camunda:out` of a call
//! activity become its inputs and outputs; and a script or condition kept in a
//! file of its own (`camunda:resource`) is taken in when the text of that file
//! is given with the import (`import_with`).
//!
//! Expressions. Tracegate's own expressions are written with a leading `=`, the
//! way BPMN tools mark an expression, and without a `language`. A FEEL
//! expression (kept here with its leading `=`) is written with
//! `language="feel"`, and a flow condition in a scripting language with the
//! name of that language, as other engines write it. Reading a file of its
//! own, Tracegate takes an expression without a language as its own; reading a
//! file of another tool, `=x` is FEEL and stays FEEL, `${x}` and `#{x}` (JUEL)
//! are read as Tracegate's own, and a `language` is kept on the flow.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use roxmltree::{Document, Node as Xml};
use serde_json::{Map, Value, json};

use crate::db::Process;
use crate::error::{AppError, Result};
use crate::model::{
    Edge, Graph, Node, Position, ProcessSource, Role, Size, Trigger, edge_kind, node_kind, parse_cycle, parse_date,
    parse_duration_seconds,
};

const NS_TG: &str = "urn:tracegate:bpmn-extension:1.0";
const TASK_TYPES: &[&str] = &["user", "service", "manual", "script", "send", "receive", "businessRule"];

/// The BPMN event definition for a Tracegate event type.
fn definition_tag(event_type: &str) -> Option<&'static str> {
    Some(match event_type {
        "message" => "message",
        "timer" => "timer",
        "signal" => "signal",
        "conditional" => "conditional",
        "escalation" => "escalation",
        "error" => "error",
        "terminate" => "terminate",
        "link" => "link",
        "cancel" => "cancel",
        "compensation" | "compensate" => "compensate",
        _ => return None,
    })
}

/// An expression without what marks it as one: the `=` in front (FEEL, and Tracegate's own
/// expressions in its own files) or the `${ }` or `#{ }` around it (JUEL).
fn bare(expression: &str) -> String {
    let e = expression.trim();
    let e = e.strip_prefix('=').filter(|rest| !rest.starts_with('=')).unwrap_or(e).trim();
    ["${", "#{"]
        .iter()
        .find_map(|open| e.strip_prefix(open).and_then(|rest| rest.strip_suffix('}')))
        .unwrap_or(e)
        .trim()
        .to_string()
}

/// A FEEL expression the way Tracegate keeps it: with one `=` in front.
fn as_feel(expression: &str) -> String {
    let e = expression.trim();
    format!("={}", e.strip_prefix('=').filter(|rest| !rest.starts_with('=')).unwrap_or(e).trim())
}

/// Whether a text is marked as FEEL: it starts with a single `=`.
fn marked_feel(expression: &str) -> bool {
    expression.trim().strip_prefix('=').is_some_and(|rest| !rest.starts_with('='))
}

/// The language a file names (`javascript`, a MIME type, a URI), as `Edge::language` reads it:
/// empty for Tracegate's own and JUEL, `feel`, `javascript`, `python`, `groovy`, or as written.
fn language_word(written: &str) -> String {
    Edge {
        id: String::new(),
        kind: "bpmn:sequenceFlow".into(),
        source: String::new(),
        target: String::new(),
        name: String::new(),
        description: String::new(),
        condition: String::new(),
        source_handle: None,
        target_handle: None,
        data: Map::from_iter([("language".to_string(), json!(written))]),
    }
    .language()
}

/// A constant as an expression: text in quotes.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn simple_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Files a BPMN file refers to, given with the import: name (`x.groovy`, `scripts/x.groovy` or the
/// reference as the file writes it, `classpath://scripts/x.groovy`) and text.
pub type Resources = std::collections::BTreeMap<String, String>;

/// A reference to a file without where it is to be looked for (`classpath://`, `deployment://`).
fn resource_path(reference: &str) -> &str {
    let r = reference.trim();
    let r = match r.split_once("://") {
        Some((_, rest)) => rest,
        None => r.strip_prefix("classpath:").or(r.strip_prefix("deployment:")).unwrap_or(r),
    };
    r.trim_start_matches('/')
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The language of a script by the ending of its file, where the file does not name one.
fn language_of_file(reference: &str) -> &'static str {
    match file_name(resource_path(reference)).rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase()).as_deref() {
        Some("groovy" | "gvy" | "gy") => "groovy",
        Some("js" | "mjs" | "cjs") => "javascript",
        Some("py") => "python",
        Some("rb") => "ruby",
        Some("sh") => "sh",
        Some("bash") => "bash",
        Some("pl") => "perl",
        Some("php") => "php",
        Some("r") => "r",
        Some("ps1") => "powershell",
        Some("feel") => "feel",
        _ => "",
    }
}

/// How to hand over a file the BPMN file refers to.
fn how_to_supply(reference: &str) -> String {
    format!(
        "give its text with the import, as resources: {{\"{}\": \"...\"}}",
        file_name(resource_path(reference)).replace('"', "'")
    )
}

/// The text inside `name("...")`, e.g. the `PT1H` of `duration("PT1H")`.
fn call_text<'t>(text: &'t str, name: &str) -> Option<&'t str> {
    let inner = text.trim().strip_prefix(name)?.trim_start().strip_prefix('(')?.strip_suffix(')')?.trim();
    inner.strip_prefix('"')?.strip_suffix('"').filter(|t| !t.contains('"'))
}

/// The time of a timer as the file writes it. Other tools may write it as a FEEL text or call
/// (`="PT1H"`, `=duration("PT1H")`, `=cycle(3, duration("PT1H"))`): the time itself is kept.
fn timer_text(written: &str) -> String {
    let text = bare(written);
    if let Some(plain) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).filter(|t| !t.contains('"')) {
        return plain.trim().to_string();
    }
    for name in ["duration", "date and time", "date"] {
        if let Some(inner) = call_text(&text, name) {
            return inner.trim().to_string();
        }
    }
    if let Some(inner) =
        text.strip_prefix("cycle").map(str::trim_start).and_then(|t| t.strip_prefix('(')).and_then(|t| t.strip_suffix(')'))
    {
        let (repeat, every) = match inner.split_once(',') {
            Some((n, every)) if n.trim().parse::<u32>().is_ok() => (n.trim(), every),
            _ => ("", inner),
        };
        if let Some(every) = call_text(every, "duration") {
            return format!("R{repeat}/{}", every.trim());
        }
    }
    text
}

/// An attribute by its local name, whatever its namespace (`camunda:collection`, `zeebe:...`).
fn attr_any<'a>(x: Xml<'a, '_>, name: &str) -> Option<&'a str> {
    x.attributes().find(|a| a.name() == name).map(|a| a.value())
}

fn child<'a, 'i>(x: Xml<'a, 'i>, name: &str) -> Option<Xml<'a, 'i>> {
    elements(x).find(|c| local(c) == name)
}

fn label(x: Xml) -> String {
    x.attribute("name").filter(|n| !n.trim().is_empty()).or(x.attribute("id")).unwrap_or_default().trim().to_string()
}

#[derive(Clone, Copy)]
struct Bounds {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn num(x: Xml, attr: &str) -> f64 {
    x.attribute(attr).and_then(|v| v.parse().ok()).unwrap_or(0.0)
}

fn local<'a>(x: &Xml<'a, '_>) -> &'a str {
    x.tag_name().name()
}

fn elements<'a, 'i>(x: Xml<'a, 'i>) -> impl Iterator<Item = Xml<'a, 'i>> {
    x.children().filter(|c| c.is_element())
}

/// Makes any XML id acceptable as a Tracegate id.
fn sid(raw: &str) -> String {
    let mut out: String =
        raw.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' }).collect();
    if !out.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') {
        out.insert(0, '_');
    }
    out
}

fn side(b: Bounds, p: (f64, f64)) -> &'static str {
    let d = [
        ((p.0 - b.x).abs(), "left"),
        ((p.0 - (b.x + b.w)).abs(), "right"),
        ((p.1 - b.y).abs(), "top"),
        ((p.1 - (b.y + b.h)).abs(), "bottom"),
    ];
    d.iter().min_by(|a, b| a.0.partial_cmp(&b.0).unwrap()).unwrap().1
}

struct Import<'a> {
    shapes: HashMap<&'a str, Bounds>,
    routes: HashMap<&'a str, Vec<(f64, f64)>>,
    /// Sub-process shapes drawn expanded (`isExpanded="true"`).
    expanded: HashSet<&'a str>,
    /// Root messages, signals, errors and escalations by id: the name, or for errors and escalations the code.
    refs: HashMap<&'a str, String>,
    /// Correlation keys that some tools keep on the message.
    keys: HashMap<&'a str, String>,
    /// The sub-processes around the element being read, innermost last.
    scope: Vec<String>,
    /// Sub-processes drawn collapsed although they have inner steps: those steps are laid out anew.
    collapsed: Vec<String>,
    /// The file was written by Tracegate: what its elements say is all they mean.
    own: bool,
    /// The file says that its expressions are FEEL unless they say otherwise (`expressionLanguage`).
    feel_default: bool,
    /// Files the BPMN file refers to (scripts kept outside it), as given with the import:
    /// the name they were given under, their text, and whether the file referred to them.
    resources: Vec<(String, String, bool)>,
    /// What `camunda:in` and `camunda:out` say about the call activity being read: whether it
    /// hands over everything, and whether it takes everything back.
    call_flags: HashMap<&'static str, bool>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    warnings: Vec<String>,
}

impl<'a> Import<'a> {
    fn node(&mut self, x: Xml<'a, '_>, kind: &str, data: Map<String, Value>) -> Option<&mut Node> {
        let raw_id = x.attribute("id")?;
        let mut kind = kind.to_string();
        if let Some(k) = x.attribute((NS_TG, "kind"))
            && node_kind(k).is_some()
        {
            kind = k.to_string();
        }
        let info = node_kind(&kind)?;
        let bounds = self.shapes.get(raw_id).copied();
        let mut data = data;
        if let Some(extra) = x.attribute((NS_TG, "data")).and_then(|d| serde_json::from_str::<Map<String, Value>>(d).ok()) {
            data.extend(extra);
        }
        let description = elements(x)
            .find(|c| local(c) == "documentation")
            .and_then(|d| d.text())
            .map(|t| t.trim().to_string())
            .unwrap_or_default();
        self.nodes.push(Node {
            id: sid(raw_id),
            kind,
            name: x.attribute("name").unwrap_or_default().trim().to_string(),
            description,
            trigger: match x.attribute((NS_TG, "trigger")) {
                Some("manual") => Some(Trigger::Manual),
                Some("automatic") => Some(Trigger::Automatic),
                _ => None,
            },
            auto_complete: x.attribute((NS_TG, "autoComplete")).and_then(|v| v.parse().ok()),
            position: bounds.map(|b| Position { x: b.x, y: b.y }),
            size: bounds
                .filter(|b| (b.w - info.width).abs() > 1.0 || (b.h - info.height).abs() > 1.0)
                .map(|b| Size { width: b.w, height: b.h }),
            run: x.attribute((NS_TG, "run")).and_then(|r| serde_json::from_str(r).ok()),
            parent: self.scope.last().cloned(),
            attached_to: None,
            data,
        });
        self.nodes.last_mut()
    }

    fn edge(&mut self, x: Xml<'a, '_>, kind: &str, source: &str, target: &str) {
        let raw_id = x.attribute("id").unwrap_or_default();
        let mut kind = kind.to_string();
        if let Some(k) = x.attribute((NS_TG, "kind"))
            && edge_kind(k).is_some()
        {
            kind = k.to_string();
        }
        let route = self.routes.get(raw_id);
        let handle = |end: &str, first: bool| -> Option<String> {
            let b = self.shapes.get(end)?;
            let pts = route?;
            let p = if first { pts.first()? } else { pts.last()? };
            Some(side(*b, *p).to_string())
        };
        let (source_handle, target_handle) = (handle(source, true), handle(target, false));
        let description = elements(x)
            .find(|c| local(c) == "documentation")
            .and_then(|d| d.text())
            .map(|t| t.trim().to_string())
            .unwrap_or_default();
        let mut data =
            x.attribute((NS_TG, "data")).and_then(|d| serde_json::from_str::<Map<String, Value>>(d).ok()).unwrap_or_default();
        let mut condition = String::new();
        if let Some(c) = child(x, "conditionExpression") {
            let (mut text, mut language) = self.expression(c);
            let mut written = c.text().unwrap_or_default().trim().to_string();
            // A condition kept in a file of its own (`camunda:resource`): its text, when it was given.
            if let Some(file) = attr_any(c, "resource").map(str::trim).filter(|f| !f.is_empty()) {
                let flow = if raw_id.is_empty() { source } else { raw_id };
                match self.resource(file) {
                    Some(body) => {
                        if c.attribute("language").is_none() {
                            language = language_word(language_of_file(file));
                        }
                        written = body.trim().to_string();
                        text = match language.as_str() {
                            "" => bare(&written),
                            "feel" => as_feel(&written),
                            _ => written.clone(),
                        };
                    }
                    None => self.warnings.push(format!(
                        "The condition of flow '{flow}' is in the file '{file}', which was not given; a person decides there. To have it evaluated, {}.",
                        how_to_supply(file)
                    )),
                }
            }
            // Where Tracegate's own data names the language, the text is what was written there.
            condition = if data.contains_key("language") { written } else { text };
            if !matches!(language.as_str(), "" | "feel") && !data.contains_key("language") {
                data.insert("language".into(), json!(language));
                if crate::model::conditions_script(&language).is_none() && !condition.is_empty() {
                    self.warnings.push(format!(
                        "The condition of flow '{}' is written in '{language}', which is not evaluated (javascript, python and groovy are, by a worker); a person decides there.",
                        if raw_id.is_empty() { source } else { raw_id }
                    ));
                }
            }
        }
        self.edges.push(Edge {
            id: if raw_id.is_empty() { String::new() } else { sid(raw_id) },
            kind,
            source: sid(source),
            target: sid(target),
            name: x.attribute("name").or(x.attribute((NS_TG, "name"))).unwrap_or_default().trim().to_string(),
            description,
            condition,
            source_handle,
            target_handle,
            data,
        });
    }

    /// The text of a file the BPMN file refers to, when it was given with the import: found by
    /// the reference as written, by its path, or by its file name when only one given file has it.
    fn resource(&mut self, reference: &str) -> Option<String> {
        let path = resource_path(reference);
        let found = self
            .resources
            .iter()
            .position(|(name, _, _)| name.trim() == reference.trim())
            .or_else(|| self.resources.iter().position(|(name, _, _)| resource_path(name) == path))
            .or_else(|| {
                let mut same =
                    self.resources.iter().enumerate().filter(|(_, r)| file_name(resource_path(&r.0)) == file_name(path));
                same.next().filter(|_| same.next().is_none()).map(|(i, _)| i)
            })?;
        self.resources[found].2 = true;
        Some(self.resources[found].1.clone())
    }

    /// A formal expression of the file as Tracegate keeps it, and the language it is in: empty
    /// for Tracegate's own (JUEL is read as that), `feel` (the text then starts with `=`), or
    /// the language the file names, with the text as it is written.
    fn expression(&self, x: Xml<'a, '_>) -> (String, String) {
        let text = x.text().unwrap_or_default().trim();
        match x.attribute("language").map(language_word).as_deref() {
            Some("feel") => (as_feel(text), "feel".into()),
            Some("") => (bare(text), String::new()),
            Some(other) => (text.to_string(), other.to_string()),
            // In its own files Tracegate writes its own expressions with a `=` and no language.
            None if self.own => (bare(text), String::new()),
            None if marked_feel(text) || (self.feel_default && !text.starts_with(['$', '#'])) => (as_feel(text), "feel".into()),
            None => (bare(text), String::new()),
        }
    }

    /// An expression a tool keeps in an attribute (`zeebe:input source="=x"`): FEEL stays FEEL.
    fn value(&self, text: &str) -> String {
        if !self.own && marked_feel(text) { as_feel(text) } else { bare(text) }
    }

    /// A condition that belongs to an element rather than a flow (`what`: which one), and the
    /// scripting language it is written in, if any: a worker evaluates it then, as for a flow.
    /// The activation condition of a complex gateway is the engine's alone.
    fn condition(&mut self, owner: Xml<'a, '_>, x: Xml<'a, '_>, what: &str) -> Option<(String, String)> {
        let (text, language) = self.expression(x);
        if text.is_empty() {
            return None;
        }
        if matches!(language.as_str(), "" | "feel") {
            return Some((text, String::new()));
        }
        if what == "activation condition" {
            self.warnings.push(format!(
                "The {what} of '{}' is written in '{language}'. It is worked out by the engine itself; write it as an expression.",
                label(owner)
            ));
            return Some((text, String::new()));
        }
        Some((text, language))
    }

    /// Input and output mappings as other tools write them (`zeebe:ioMapping`,
    /// `camunda:inputOutput`, and on call activities `camunda:in` and `camunda:out`): `data.input`
    /// and `data.output`, name and expression.
    fn io_mapping(&mut self, x: Xml<'a, '_>, data: &mut Map<String, Value>) {
        let Some(extensions) = child(x, "extensionElements") else { return };
        let call = local(&x) == "callActivity";
        // A called item gets everything unless the file says otherwise; here, inputs replace that.
        let hands_all = !extensions.descendants().any(|d| {
            d.is_element() && local(&d) == "calledElement" && d.attribute("propagateAllParentVariables") == Some("false")
        });
        let (mut input, mut output) = (Map::new(), Map::new());
        let mut left_out: Vec<String> = Vec::new();
        let mut camunda = false;
        for holder in elements(extensions).filter(|c| matches!(local(c), "ioMapping" | "inputOutput")) {
            camunda |= local(&holder) == "inputOutput";
            for entry in elements(holder) {
                let into = match local(&entry) {
                    "input" | "inputParameter" => &mut input,
                    "output" | "outputParameter" => &mut output,
                    _ => continue,
                };
                let (name, expression) = match local(&holder) {
                    // Zeebe: `source` is a FEEL expression, or a text as it stands.
                    "ioMapping" => {
                        let source = entry.attribute("source").unwrap_or_default().trim();
                        let expression = if marked_feel(source) { self.value(source) } else { quoted(source) };
                        (entry.attribute("target").unwrap_or_default().trim(), Some(expression))
                    }
                    // Camunda 7: the text is JUEL, or a text as it stands; lists, maps and scripts are elements.
                    _ => {
                        let text = entry.text().unwrap_or_default().trim();
                        let expression = if elements(entry).next().is_some() {
                            None
                        } else if text.starts_with("${") || text.starts_with("#{") {
                            Some(bare(text))
                        } else {
                            Some(quoted(text))
                        };
                        (entry.attribute("name").unwrap_or_default().trim(), expression)
                    }
                };
                match expression.filter(|_| simple_name(name)) {
                    Some(expression) => {
                        into.insert(name.to_string(), json!(expression));
                    }
                    None => left_out.push(name.to_string()),
                }
            }
        }
        // Camunda 7 says what a called process is handed and hands back with `camunda:in` and `camunda:out`.
        let passed: Vec<Xml<'a, '_>> = elements(extensions).filter(|c| call && matches!(local(c), "in" | "out")).collect();
        if !passed.is_empty() {
            self.called_with(x, &passed, &mut input, &mut output, &mut left_out);
        }
        if !left_out.is_empty() {
            self.warnings.push(format!(
                "Of the input and output mappings of '{}', {} could not be taken over (a mapping needs a plain variable name and one expression).",
                label(x),
                left_out.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ")
            ));
        }
        if call && passed.is_empty() && hands_all && !input.is_empty() {
            if camunda {
                self.warnings.push(format!(
                    "The input parameters of call activity '{}' were not taken over: in the file they are variables of the call activity itself, which the called process gets only through camunda:in, while here the inputs of a call activity are what the called item is handed.",
                    label(x)
                ));
                input.clear();
            } else {
                // Zeebe: the called process gets all variables, and these in addition.
                data.insert("input_all".into(), json!(true));
            }
        }
        // Zeebe hands back everything the called process set unless the file says otherwise or names outputs.
        let zeebe_call = extensions.descendants().find(|d| d.is_element() && local(d) == "calledElement");
        if call && output.is_empty() && zeebe_call.is_some_and(|z| z.attribute("propagateAllChildVariables") != Some("false")) {
            data.insert("output_all".into(), json!(true));
        }
        for flag in ["input_all", "output_all"] {
            if let Some(said) = self.call_flags.remove(flag) {
                data.insert(flag.into(), json!(said));
            }
        }
        if !input.is_empty() {
            data.insert("input".into(), Value::Object(input));
        }
        if !output.is_empty() {
            data.insert("output".into(), Value::Object(output));
        }
    }

    /// `camunda:in` and `camunda:out` of a call activity, as the inputs and outputs of the call:
    /// here a call activity without inputs hands the called item everything it sees and one with
    /// inputs only those; its outputs are worked out over the variables the called item ended
    /// with and set under their names, and what the called item changed is kept under the id of
    /// the call activity besides (nothing else of it reaches the caller's variables).
    ///
    /// `input` and `output` come in holding the call activity's `camunda:inputParameter`s and
    /// `camunda:outputParameter`s, which in Camunda are variables of the call activity itself.
    fn called_with(
        &mut self,
        x: Xml<'a, '_>,
        passed: &[Xml<'a, '_>],
        input: &mut Map<String, Value>,
        output: &mut Map<String, Value>,
        left_out: &mut Vec<String>,
    ) {
        let own = std::mem::take(input);
        let wanted = std::mem::take(output);
        let names = |list: &[String]| list.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ");
        let is_local = |c: &Xml| c.attribute("local") == Some("true");
        let all = |c: &Xml| c.attribute("variables").is_some_and(|v| v.trim() == "all");
        // What one `in` or `out` reads: a variable, or an expression (JUEL, or a text as it stands).
        let read = |c: &Xml| -> Option<(String, bool)> {
            if let Some(source) = c.attribute("source").map(str::trim).filter(|s| !s.is_empty()) {
                return simple_name(source).then(|| (source.to_string(), true));
            }
            let text = c.attribute("sourceExpression").map(str::trim).filter(|s| !s.is_empty())?;
            Some((if text.starts_with("${") || text.starts_with("#{") { bare(text) } else { quoted(text) }, false))
        };

        // ---- what the called item is handed
        let ins: Vec<Xml> = passed.iter().copied().filter(|c| local(c) == "in").collect();
        let everything = ins.iter().any(|c| all(c) && !is_local(c));
        let everything_own = ins.iter().any(|c| all(c) && is_local(c));
        let mut handed = Map::new();
        for c in ins.iter().filter(|c| !all(c)) {
            if let Some(key) = c.attribute("businessKey").map(bare).filter(|k| !k.is_empty()) {
                // The called item always carries the external reference of the calling one.
                let same = key.replace(' ', "");
                if !matches!(
                    same.as_str(),
                    "execution.processBusinessKey" | "execution.businessKey" | "execution.getProcessBusinessKey()"
                ) {
                    self.warnings.push(format!(
                        "The business key '{key}' that call activity '{}' gives the called process was not taken over: here the called item always carries the external reference of the calling item.",
                        label(x)
                    ));
                }
                continue;
            }
            let target = c.attribute("target").unwrap_or_default().trim();
            let expression = match read(c) {
                // A variable of the call activity itself: what it was set to.
                Some((source, true)) if own.contains_key(&source) => own[&source].as_str().map(str::to_string),
                // `local`: only the call activity's own variables are looked at.
                Some((source, true)) if is_local(c) => {
                    self.warnings.push(format!(
                        "Call activity '{}' hands over '{source}' as one of its own variables (local), but it has no input parameter of that name; '{target}' was left out.",
                        label(x)
                    ));
                    continue;
                }
                Some((expression, _)) => Some(expression),
                None => None,
            };
            match expression.filter(|_| simple_name(target)) {
                Some(expression) => {
                    handed.insert(target.to_string(), json!(expression));
                }
                None => left_out.push(if target.is_empty() { "camunda:in".to_string() } else { target.to_string() }),
            }
        }
        if everything {
            // Everything, and the call activity's own variables and the named ones in addition.
            for (name, expression) in &own {
                handed.entry(name.clone()).or_insert(expression.clone());
            }
            if !handed.is_empty() {
                self.call_flags.insert("input_all", true);
            }
            *input = handed;
        } else {
            if everything_own {
                for (name, expression) in &own {
                    handed.entry(name.clone()).or_insert(expression.clone());
                }
            }
            if handed.is_empty() {
                // Nothing is handed over: said outright, since no inputs would mean everything.
                self.call_flags.insert("input_all", false);
            }
            *input = handed;
        }

        // ---- what comes back
        let outs: Vec<Xml> = passed.iter().copied().filter(|c| local(c) == "out").collect();
        let everything_back = outs.iter().any(&all);
        // What each `out` sets, by its target; `local` ones stay with the call activity.
        let mut set: Vec<(String, String, bool)> = Vec::new();
        for c in outs.iter().filter(|c| !all(c)) {
            let target = c.attribute("target").unwrap_or_default().trim();
            match read(c).filter(|_| simple_name(target)) {
                Some((expression, _)) => set.push((target.to_string(), expression, is_local(c))),
                None => left_out.push(if target.is_empty() { "camunda:out".to_string() } else { target.to_string() }),
            }
        }
        let mut back = Map::new();
        for (target, expression, kept_local) in &set {
            if !kept_local {
                back.insert(target.clone(), json!(expression));
            }
        }
        // An output parameter that only passes on what a `camunda:out` set is that value under another name.
        let mut over_called: Vec<String> = Vec::new();
        for (name, expression) in &wanted {
            let text = expression.as_str().unwrap_or_default();
            match set.iter().find(|(target, _, _)| target == text) {
                Some((_, source, _)) => {
                    back.insert(name.clone(), json!(source));
                }
                None => {
                    over_called.push(name.clone());
                    back.insert(name.clone(), expression.clone());
                }
            }
        }
        if !over_called.is_empty() {
            self.warnings.push(format!(
                "The output parameter(s) {} of call activity '{}' are worked out over the variables of the called item here; in the file, over those of the calling one.",
                names(&over_called),
                label(x)
            ));
        }
        if everything_back {
            self.call_flags.insert("output_all", true);
        }
        *output = back;
    }

    /// What an event waits for or makes happen, from its event definitions. One definition is
    /// kept flat; several become `data.events`, one entry each.
    fn event_data(&mut self, x: Xml<'a, '_>) -> Map<String, Value> {
        // A definition is written inside the event, or once elsewhere in the file and referred to
        // by its id (`eventDefinitionRef`): both count the same, in the order they stand.
        let mut definitions = Vec::new();
        for c in elements(x) {
            if local(&c).ends_with("EventDefinition") {
                definitions.push(c);
            } else if local(&c) == "eventDefinitionRef" {
                let written = c.text().unwrap_or_default().trim();
                // The id may carry the prefix of the file's own namespace (`tns:Timer_1`).
                let id = written.rsplit(':').next().unwrap_or(written);
                let found = x
                    .document()
                    .root()
                    .descendants()
                    .find(|d| d.is_element() && local(d).ends_with("EventDefinition") && d.attribute("id") == Some(id));
                match found {
                    Some(def) => definitions.push(def),
                    None => self.warnings.push(format!(
                        "'{}' refers to the event definition '{written}', which the file does not hold; it was left out.",
                        label(x)
                    )),
                }
            }
        }
        let mut read: Vec<Map<String, Value>> = definitions.iter().map(|def| self.definition_data(x, *def)).collect();
        if read.len() <= 1 {
            return read.pop().unwrap_or_default();
        }
        let mut data = Map::new();
        data.insert("events".into(), Value::Array(read.into_iter().map(Value::Object).collect()));
        if x.attribute("parallelMultiple") == Some("true") {
            data.insert("parallel".into(), json!(true));
        }
        data
    }

    fn definition_data(&mut self, x: Xml<'a, '_>, def: Xml<'a, '_>) -> Map<String, Value> {
        let mut data = Map::new();
        let kind = match local(&def).trim_end_matches("EventDefinition") {
            "compensate" => "compensation",
            other => other,
        };
        data.insert("event_type".into(), json!(kind));
        match kind {
            "timer" => {
                // The text is kept as it is written (PT10M, P1M, 2026-12-24T10:00:00Z, R3/PT10M, 0 2 * * *): the engine reads these.
                for (tag, key) in [("timeDuration", "duration"), ("timeDate", "date"), ("timeCycle", "cycle")] {
                    let Some(text) = child(def, tag).and_then(|d| d.text()).map(timer_text).filter(|t| !t.is_empty()) else {
                        continue;
                    };
                    let understood = match key {
                        "duration" => crate::calendar::Span::parse(&json!(text)).is_some(),
                        "date" => parse_date(&text).is_some(),
                        _ => parse_cycle(&text).is_some(),
                    };
                    if !understood {
                        self.warnings.push(format!(
                            "The {key} '{text}' of timer '{}' was not understood (use e.g. PT10M, P1M, 2026-12-24T10:00:00Z, R3/PT10M or a cron expression such as 0 2 * * *); the timer does not fire by itself.",
                            label(x)
                        ));
                    }
                    data.insert(key.into(), json!(text));
                }
            }
            "message" | "signal" | "error" | "escalation" => {
                // Camunda 7 lets a thrown signal carry variables (`camunda:in`): `data.payload`.
                let carried: Vec<Xml> = child(def, "extensionElements")
                    .filter(|_| kind == "signal" && matches!(local(&x), "intermediateThrowEvent" | "endEvent"))
                    .map(|e| elements(e).filter(|c| local(c) == "in").collect())
                    .unwrap_or_default();
                if carried.iter().any(|c| c.attribute("variables").is_some_and(|v| v.trim() == "all")) {
                    data.insert("payload".into(), json!("all"));
                } else if !carried.is_empty() {
                    let (mut payload, mut left_out) = (Map::new(), Vec::new());
                    for c in &carried {
                        let target = c.attribute("target").unwrap_or_default().trim();
                        let source = c.attribute("source").map(str::trim).filter(|s| simple_name(s)).map(str::to_string);
                        let expression = source.or_else(|| {
                            let text = c.attribute("sourceExpression").map(str::trim).filter(|s| !s.is_empty())?;
                            Some(if text.starts_with("${") || text.starts_with("#{") { bare(text) } else { quoted(text) })
                        });
                        match expression.filter(|_| simple_name(target)) {
                            Some(expression) => {
                                payload.insert(target.to_string(), json!(expression));
                            }
                            None => left_out.push(format!("'{target}'")),
                        }
                    }
                    if !left_out.is_empty() {
                        self.warnings.push(format!(
                            "Of the variables the signal thrown by '{}' carries, {} could not be taken over (each needs a plain variable name and a source).",
                            label(x),
                            left_out.join(", ")
                        ));
                    }
                    if !payload.is_empty() {
                        data.insert("payload".into(), Value::Object(payload));
                    }
                }
                if let Some(id) = def.attribute(format!("{kind}Ref").as_str()) {
                    if let Some(name) = self.refs.get(id) {
                        data.insert(kind.into(), json!(name));
                    }
                    if let Some(key) = self.keys.get(id).filter(|_| kind == "message") {
                        data.insert("correlation_key".into(), json!(key));
                    }
                }
            }
            "link" => {
                if let Some(name) = def.attribute("name").map(str::trim).filter(|n| !n.is_empty()) {
                    data.insert("link".into(), json!(name));
                }
            }
            "conditional" => {
                if let Some((condition, language)) = child(def, "condition").and_then(|c| self.condition(x, c, "condition")) {
                    data.insert("condition".into(), json!(condition));
                    if !language.is_empty() {
                        data.insert("language".into(), json!(language));
                    }
                }
            }
            "compensation" => {
                if let Some(activity) = def.attribute("activityRef") {
                    data.insert("activity".into(), json!(sid(activity)));
                }
            }
            _ => {}
        }
        data
    }

    /// What tasks, sub-processes and call activities share: loops and compensation.
    fn activity_data(&mut self, x: Xml<'a, '_>, data: &mut Map<String, Value>) {
        if x.attribute("isForCompensation") == Some("true") {
            data.insert("for_compensation".into(), json!(true));
        }
        if let Some(mi) = child(x, "multiInstanceLoopCharacteristics") {
            // The list has no simple standard form: Tracegate's own attribute first, then the usual vendor ones.
            let zeebe = mi.descendants().find(|d| d.is_element() && local(d) == "loopCharacteristics");
            let collection = mi
                .attribute((NS_TG, "collection"))
                .or(attr_any(mi, "collection"))
                .or(zeebe.and_then(|z| z.attribute("inputCollection")))
                .or(child(mi, "loopCardinality").and_then(|c| c.text()))
                .map(|text| self.value(text))
                .unwrap_or_default();
            let element = mi
                .attribute((NS_TG, "element"))
                .or(attr_any(mi, "elementVariable"))
                .or(zeebe.and_then(|z| z.attribute("inputElement")))
                .map(|e| e.trim().to_string())
                .unwrap_or_default();
            let (completion, completion_language) =
                child(mi, "completionCondition").and_then(|c| self.condition(x, c, "completion condition")).unwrap_or_default();
            let mut spec = Map::new();
            spec.insert("collection".into(), json!(collection));
            if !element.is_empty() {
                spec.insert("element".into(), json!(element));
            }
            if mi.attribute("isSequential") == Some("true") {
                spec.insert("sequential".into(), json!(true));
            }
            if !completion.is_empty() {
                spec.insert("completion_condition".into(), json!(completion));
            }
            if !completion_language.is_empty() {
                spec.insert("completion_language".into(), json!(completion_language));
            }
            if collection.is_empty() {
                self.warnings.push(format!(
                    "'{}' is multi-instance, but the file does not say over which list in a way Tracegate reads; set its collection.",
                    label(x)
                ));
            }
            data.insert("multi_instance".into(), Value::Object(spec));
        } else if let Some(lp) = child(x, "standardLoopCharacteristics") {
            let mut spec = Map::new();
            let (condition, language) =
                child(lp, "loopCondition").and_then(|c| self.condition(x, c, "loop condition")).unwrap_or_default();
            spec.insert("condition".into(), json!(condition));
            if !language.is_empty() {
                spec.insert("language".into(), json!(language));
            }
            if lp.attribute("testBefore") == Some("true") {
                spec.insert("test_before".into(), json!(true));
            }
            if let Some(max) = lp.attribute("loopMaximum").and_then(|m| m.trim().parse::<u32>().ok()).filter(|m| *m > 0) {
                spec.insert("max".into(), json!(max));
            }
            data.insert("loop".into(), Value::Object(spec));
        }
        self.io_mapping(x, data);
    }

    /// A script task: Tracegate's own assignments and FEEL expressions are worked out by the
    /// engine; a script in a language is run by a worker with the interpreter of that language.
    fn script_data(&mut self, x: Xml<'a, '_>, data: &mut Map<String, Value>) {
        // Zeebe writes a FEEL script as an expression with the variable its result goes to.
        let zeebe = x.descendants().find(|d| d.is_element() && local(d) == "script" && d.attribute("expression").is_some());
        if let Some(z) = zeebe {
            data.insert("script_format".into(), json!("feel"));
            data.insert("script".into(), json!(bare(z.attribute("expression").unwrap_or_default())));
            if let Some(result) = z.attribute("resultVariable").map(str::trim).filter(|r| !r.is_empty()) {
                data.insert("result_variable".into(), json!(result));
            }
            return;
        }
        let mut format = x.attribute("scriptFormat").unwrap_or_default().trim();
        let inline = child(x, "script").and_then(|s| s.text()).filter(|s| !s.trim().is_empty()).map(str::to_string);
        // A script kept in a file of its own (`camunda:resource`): its text, when it was given with the import.
        let file = attr_any(x, "resource").map(str::trim).filter(|f| !f.is_empty());
        let script = match (inline, file) {
            (Some(script), _) => script,
            (None, Some(file)) => {
                if format.is_empty() {
                    format = language_of_file(file);
                }
                match self.resource(file) {
                    Some(text) if !text.trim().is_empty() => text,
                    _ => {
                        if !format.is_empty() {
                            data.insert("script_format".into(), json!(format));
                        }
                        self.warnings.push(format!(
                            "The script of '{}' is in the file '{file}', which was not given: the task has no script and waits for a person. To have it run, {}.",
                            label(x),
                            how_to_supply(file)
                        ));
                        return;
                    }
                }
            }
            (None, None) => return,
        };
        let script = script.as_str();
        let assignments: Option<Map<String, Value>> = script
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|line| {
                let (name, expression) = line.split_once('=')?;
                let name = name.trim();
                (simple_name(name) && !expression.trim().is_empty()).then(|| (name.to_string(), json!(expression.trim())))
            })
            .collect();
        match assignments.filter(|_| format.eq_ignore_ascii_case("tracegate")) {
            Some(set) => {
                data.insert("set".into(), Value::Object(set));
            }
            None if format.eq_ignore_ascii_case("feel") => {
                // One FEEL expression; its value goes to the result variable.
                data.insert("script".into(), json!(bare(script)));
                data.insert("script_format".into(), json!("feel"));
                if let Some(result) = attr_any(x, "resultVariable").map(str::trim).filter(|r| !r.is_empty()) {
                    data.insert("result_variable".into(), json!(result));
                }
            }
            None => {
                data.insert("script".into(), json!(script));
                if !format.is_empty() {
                    data.insert("script_format".into(), json!(format));
                }
                if format.eq_ignore_ascii_case("juel") {
                    self.warnings.push(format!(
                        "The script of '{}' is in {format}, which no interpreter runs; set variables with data.set instead.",
                        label(x)
                    ));
                }
            }
        }
    }

    /// A business-rule task of another tool names its decision; the table itself lives in a DMN
    /// file, which is stored on its own (`decision_import`) and found by that name.
    fn decision_ref(&mut self, x: Xml<'a, '_>, data: &mut Map<String, Value>) {
        let called = x.descendants().find(|d| d.is_element() && local(d) == "calledDecision");
        let named = attr_any(x, "decisionRef").or_else(|| called.and_then(|d| d.attribute("decisionId")));
        let Some(reference) = named.map(str::trim).filter(|r| !r.is_empty()) else { return };
        data.insert("decision_ref".into(), json!(bare(reference)));
        let result = attr_any(x, "resultVariable").or_else(|| called.and_then(|d| d.attribute("resultVariable")));
        if let Some(result) = result.map(str::trim).filter(|r| !r.is_empty()) {
            data.insert("result_variable".into(), json!(result));
        }
        if let Some(shape) = attr_any(x, "mapDecisionResult").map(str::trim).filter(|m| !m.is_empty()) {
            data.insert("map_decision_result".into(), json!(shape));
        }
    }

    fn message_ref(&self, x: Xml<'a, '_>, data: &mut Map<String, Value>) {
        let Some(id) = x.attribute("messageRef") else { return };
        if let Some(name) = self.refs.get(id) {
            data.insert("message".into(), json!(name));
        }
        if let Some(key) = self.keys.get(id) {
            data.insert("correlation_key".into(), json!(key));
        }
    }

    fn element(&mut self, x: Xml<'a, '_>) {
        let tag = local(&x);
        match tag {
            "startEvent" => {
                let mut data = self.event_data(x);
                // The start event of an event sub-process may leave the rest of its scope running.
                if x.attribute("isInterrupting") == Some("false") {
                    data.insert("interrupting".into(), json!(false));
                }
                self.node(x, "bpmn:startEvent", data);
            }
            "endEvent" => {
                let data = self.event_data(x);
                self.node(x, "bpmn:endEvent", data);
            }
            "intermediateCatchEvent" => {
                let data = self.event_data(x);
                self.node(x, "bpmn:intermediateEvent", data);
            }
            "boundaryEvent" => {
                let mut data = self.event_data(x);
                if x.attribute("cancelActivity") == Some("false") {
                    data.insert("interrupting".into(), json!(false));
                }
                let host = x.attribute("attachedToRef").map(sid);
                if let Some(n) = self.node(x, "bpmn:boundaryEvent", data) {
                    n.attached_to = host;
                }
            }
            "intermediateThrowEvent" => {
                let data = self.event_data(x);
                if let Some(n) = self.node(x, "bpmn:intermediateEvent", data) {
                    n.auto_complete.get_or_insert(true);
                }
            }
            "task" | "userTask" | "serviceTask" | "manualTask" | "scriptTask" | "sendTask" | "receiveTask"
            | "businessRuleTask" => {
                let mut data = Map::new();
                if let Some(t) = tag.strip_suffix("Task") {
                    data.insert("task_type".into(), json!(t));
                }
                // A receive task without incoming flow that creates the item when its message comes.
                if tag == "receiveTask" && x.attribute("instantiate") == Some("true") {
                    data.insert("instantiate".into(), json!(true));
                }
                match tag {
                    "sendTask" | "receiveTask" => self.message_ref(x, &mut data),
                    "scriptTask" => self.script_data(x, &mut data),
                    "businessRuleTask" => self.decision_ref(x, &mut data),
                    _ => {}
                }
                self.activity_data(x, &mut data);
                self.node(x, "bpmn:task", data);
                self.data_associations(x);
            }
            "subProcess" | "transaction" | "adHocSubProcess" => {
                let mut data = Map::new();
                match tag {
                    "transaction" => {
                        data.insert("transaction".into(), json!(true));
                    }
                    "adHocSubProcess" => {
                        data.insert("ad_hoc".into(), json!(true));
                        let done = child(x, "completionCondition").and_then(|c| self.condition(x, c, "completion condition"));
                        if let Some((condition, language)) = done {
                            data.insert("completion_condition".into(), json!(condition));
                            if !language.is_empty() {
                                data.insert("completion_language".into(), json!(language));
                            }
                        }
                        if x.attribute("cancelRemainingInstances") == Some("false") {
                            data.insert("cancel_remaining".into(), json!(false));
                        }
                    }
                    _ if x.attribute("triggeredByEvent") == Some("true") => {
                        data.insert("triggered_by_event".into(), json!(true));
                    }
                    _ => {}
                }
                self.activity_data(x, &mut data);
                let Some(id) = self.node(x, "bpmn:subProcess", data).map(|n| n.id.clone()) else { return };
                let before = self.nodes.len();
                self.scope.push(id.clone());
                for inner in elements(x) {
                    self.element(inner);
                }
                self.scope.pop();
                self.data_associations(x);
                let drawn_collapsed =
                    x.attribute("id").is_some_and(|raw| self.shapes.contains_key(raw) && !self.expanded.contains(raw));
                if drawn_collapsed && self.nodes.len() > before {
                    self.collapsed.push(id);
                }
            }
            "callActivity" => {
                let mut data = Map::new();
                // Zeebe names the called process in an extension element.
                let zeebe = x.descendants().find(|d| d.is_element() && local(d) == "calledElement");
                let called = x.attribute("calledElement").or_else(|| zeebe.and_then(|z| z.attribute("processId")));
                if let Some(called) = called.map(str::trim).filter(|c| !c.is_empty()) {
                    data.insert("called_process".into(), json!(called));
                }
                self.activity_data(x, &mut data);
                self.node(x, "bpmn:callActivity", data);
                self.data_associations(x);
            }
            "exclusiveGateway" => {
                self.node(x, "bpmn:exclusiveGateway", Map::new());
            }
            "eventBasedGateway" => {
                let mut data = Map::new();
                if x.attribute("instantiate") == Some("true") {
                    data.insert("instantiate".into(), json!(true));
                }
                if x.attribute("eventGatewayType").is_some_and(|t| t.eq_ignore_ascii_case("parallel")) {
                    data.insert("event_gate_type".into(), json!("parallel"));
                }
                self.node(x, "bpmn:eventBasedGateway", data);
            }
            "complexGateway" => {
                let mut data = Map::new();
                let activation = child(x, "activationCondition").and_then(|c| self.condition(x, c, "activation condition"));
                if let Some((condition, _)) = activation {
                    data.insert("activation_condition".into(), json!(condition));
                }
                self.node(x, "bpmn:complexGateway", data);
            }
            "parallelGateway" => {
                self.node(x, "bpmn:parallelGateway", Map::new());
            }
            "inclusiveGateway" => {
                self.node(x, "bpmn:inclusiveGateway", Map::new());
            }
            "dataObjectReference" => {
                self.node(x, "bpmn:dataObject", Map::new());
            }
            "dataStoreReference" => {
                self.node(x, "bpmn:dataStore", Map::new());
            }
            "textAnnotation" => {
                let text = elements(x).find(|c| local(c) == "text").and_then(|t| t.text()).unwrap_or_default().trim().to_string();
                if let Some(n) = self.node(x, "bpmn:textAnnotation", Map::new())
                    && n.name.is_empty()
                {
                    n.name = text;
                }
            }
            "participant" => {
                let mut data = Map::new();
                data.insert("pool".into(), json!(true));
                let synthetic = x.attribute((NS_TG, "synthetic")) == Some("true");
                if !synthetic && x.attribute("id").is_some_and(|id| self.shapes.contains_key(id)) {
                    self.node(x, "bpmn:lane", data);
                }
            }
            "laneSet" | "childLaneSet" => {
                for lane in elements(x).filter(|c| local(c) == "lane") {
                    self.node(lane, "bpmn:lane", Map::new());
                    for nested in elements(lane).filter(|c| local(c) == "childLaneSet") {
                        self.element(nested);
                    }
                }
            }
            "sequenceFlow" | "messageFlow" | "association" => {
                if let (Some(s), Some(t)) = (x.attribute("sourceRef"), x.attribute("targetRef")) {
                    self.edge(x, &format!("bpmn:{tag}"), s, t);
                }
            }
            // Parts of the element around them, read where that element is read.
            "documentation"
            | "extensionElements"
            | "dataObject"
            | "ioSpecification"
            | "property"
            | "category"
            | "group"
            | "incoming"
            | "outgoing"
            | "multiInstanceLoopCharacteristics"
            | "standardLoopCharacteristics"
            | "script"
            | "dataInputAssociation"
            | "dataOutputAssociation"
            | "completionCondition"
            | "activationCondition" => {}
            other => self.warnings.push(format!("BPMN element <{other}> is not supported and was skipped.")),
        }
    }

    fn data_associations(&mut self, task: Xml<'a, '_>) {
        let Some(task_id) = task.attribute("id") else { return };
        for c in elements(task) {
            let reference = |name: &str| elements(c).find(|r| local(r) == name).and_then(|r| r.text()).map(str::trim);
            match local(&c) {
                "dataInputAssociation" => {
                    if let Some(s) = reference("sourceRef") {
                        self.edge(c, "bpmn:association", s, task_id);
                    }
                }
                "dataOutputAssociation" => {
                    if let Some(t) = reference("targetRef") {
                        self.edge(c, "bpmn:association", task_id, t);
                    }
                }
                _ => {}
            }
        }
    }
}

pub fn import(xml: &str) -> Result<(ProcessSource, Vec<String>)> {
    import_with(xml, &Resources::new())
}

/// Reads a BPMN file together with the files it refers to (`camunda:resource="classpath://x.groovy"`):
/// their text by name. A script found there is taken into the process as if it were written in the file.
pub fn import_with(xml: &str, resources: &Resources) -> Result<(ProcessSource, Vec<String>)> {
    let doc = Document::parse(xml).map_err(|e| AppError::invalid(format!("not valid XML: {e}")))?;
    let root = doc.root_element();
    if local(&root) != "definitions" {
        return Err(AppError::invalid("not a BPMN 2.0 file: the root element must be <definitions>"));
    }
    let mut imp = Import {
        shapes: HashMap::new(),
        routes: HashMap::new(),
        expanded: HashSet::new(),
        refs: HashMap::new(),
        keys: HashMap::new(),
        scope: vec![],
        collapsed: vec![],
        own: root.attribute("exporter") == Some("Tracegate")
            || root.descendants().any(|x| x.namespaces().any(|ns| ns.uri() == NS_TG)),
        feel_default: root.attribute("expressionLanguage").is_some_and(|l| language_word(l) == "feel"),
        resources: resources.iter().map(|(name, text)| (name.clone(), text.clone(), false)).collect(),
        call_flags: HashMap::new(),
        nodes: vec![],
        edges: vec![],
        warnings: vec![],
    };
    // Messages, signals, errors and escalations are defined once at the top and referred to by id.
    for top in elements(root) {
        let Some(id) = top.attribute("id") else { continue };
        let named = |attr: &str| top.attribute(attr).map(str::trim).filter(|v| !v.is_empty());
        let value = match local(&top) {
            "message" | "signal" => named("name"),
            "error" => named("errorCode").or(named("name")),
            "escalation" => named("escalationCode").or(named("name")),
            _ => continue,
        };
        if let Some(value) = value {
            imp.refs.insert(id, value.to_string());
        }
        // Zeebe keeps the correlation key on the message, as a FEEL expression.
        let key =
            top.descendants().find(|d| d.is_element() && local(d) == "subscription").and_then(|s| s.attribute("correlationKey"));
        if let Some(key) = key.map(bare).filter(|k| !k.is_empty()) {
            imp.keys.insert(id, format!("${{{key}}}"));
        }
    }
    for x in root.descendants().filter(|x| x.is_element()) {
        let Some(target) = x.attribute("bpmnElement") else { continue };
        match local(&x) {
            "BPMNShape" => {
                if let Some(b) = elements(x).find(|c| local(c) == "Bounds") {
                    imp.shapes.insert(target, Bounds { x: num(b, "x"), y: num(b, "y"), w: num(b, "width"), h: num(b, "height") });
                }
                if x.attribute("isExpanded") == Some("true") {
                    imp.expanded.insert(target);
                }
            }
            "BPMNEdge" => {
                let pts = elements(x).filter(|c| local(c) == "waypoint").map(|w| (num(w, "x"), num(w, "y"))).collect();
                imp.routes.insert(target, pts);
            }
            _ => {}
        }
    }

    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    // What says how participants talk to each other rather than what one of them does.
    let mut not_drawn: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for top in elements(root) {
        match local(&top) {
            "collaboration" => {
                for c in elements(top) {
                    if matches!(local(&c), "participant" | "messageFlow" | "textAnnotation" | "association") {
                        imp.element(c);
                    } else if local(&c).to_ascii_lowercase().contains("conversation") {
                        not_drawn.insert("a conversation");
                    } else if local(&c).to_ascii_lowercase().contains("choreography") {
                        not_drawn.insert("a choreography");
                    }
                }
            }
            "choreography" | "globalChoreographyTask" => {
                not_drawn.insert("a choreography");
            }
            "globalConversation" => {
                not_drawn.insert("a conversation");
            }
            "process" => {
                if name.is_none() {
                    name = top.attribute("name").map(str::to_string).filter(|n| !n.is_empty());
                }
                for c in elements(top) {
                    if local(&c) == "documentation" {
                        description.get_or_insert_with(|| c.text().unwrap_or_default().trim().to_string());
                    } else {
                        imp.element(c);
                    }
                }
            }
            _ => {}
        }
    }
    if name.is_none() {
        name = root.attribute("name").map(str::to_string);
    }
    for what in not_drawn {
        imp.warnings.push(format!(
            "The file contains {what}. It describes how participants talk to each other, which nothing executes, and was skipped."
        ));
    }
    if imp.nodes.is_empty() {
        return Err(AppError::invalid("the BPMN file contains no process elements"));
    }

    // BPMN names the default flow on the gateway; here the default is the flow without a condition.
    for x in root.descendants().filter(|x| x.is_element()) {
        if let Some(default) = x.attribute("default").map(sid)
            && let Some(e) = imp.edges.iter_mut().find(|e| e.id == default)
        {
            e.condition.clear();
        }
    }
    // In a file of another tool, several flows out of an activity or an event are BPMN's implicit
    // split: all of them are taken (those with a condition when it holds). A flow marked as the
    // default says a choice is meant, so those elements are left as they are.
    if !imp.own {
        let defaults: HashSet<String> = root
            .descendants()
            .filter(|x| x.is_element())
            .filter_map(|x| x.attribute("default").map(|_| sid(x.attribute("id").unwrap_or_default())))
            .collect();
        let flows = |id: &str| {
            imp.edges
                .iter()
                .filter(|e| e.kind == "bpmn:sequenceFlow" && e.source == id)
                .filter(|e| imp.nodes.iter().any(|t| t.id == e.target && t.role().is_flow() && t.role() != Role::Boundary))
                .count()
        };
        let splitting: Vec<String> = imp
            .nodes
            .iter()
            .filter(|n| n.role().is_flow() && !n.role().is_gate() && !defaults.contains(&n.id) && flows(&n.id) >= 2)
            .map(|n| n.id.clone())
            .collect();
        if !splitting.is_empty() {
            let names: Vec<String> =
                imp.nodes.iter().filter(|n| splitting.contains(&n.id)).map(|n| format!("'{}'", n.label())).collect();
            for n in imp.nodes.iter_mut().filter(|n| splitting.contains(&n.id)) {
                n.data.insert("split".into(), json!("all"));
            }
            imp.warnings.push(format!(
                "{} {} several outgoing flows and no gate: as BPMN says, all of them are taken (data.split = all). Remove that setting to choose one instead.",
                names.join(", "),
                if names.len() == 1 { "has" } else { "have" }
            ));
        }
    }
    // A boundary event needs the action it sits on.
    let actions: HashSet<String> = imp.nodes.iter().filter(|n| n.role() == Role::Action).map(|n| n.id.clone()).collect();
    let homeless: Vec<String> = imp
        .nodes
        .iter()
        .filter(|n| n.role() == Role::Boundary && !n.attached_to.as_ref().is_some_and(|h| actions.contains(h)))
        .map(|n| n.id.clone())
        .collect();
    for id in &homeless {
        imp.warnings
            .push(format!("Boundary event '{id}' sits on an element that was not imported as an action; it was dropped."));
    }
    imp.nodes.retain(|n| !homeless.contains(&n.id));
    // The inner steps of a sub-process drawn collapsed have their picture elsewhere (or nowhere):
    // they are laid out anew, inside the sub-process.
    for id in std::mem::take(&mut imp.collapsed) {
        let mut inside: HashSet<String> = HashSet::from([id.clone()]);
        loop {
            let more: Vec<String> = imp
                .nodes
                .iter()
                .filter(|n| !inside.contains(&n.id) && n.parent.as_ref().is_some_and(|p| inside.contains(p)))
                .map(|n| n.id.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            inside.extend(more);
        }
        for n in imp.nodes.iter_mut().filter(|n| inside.contains(&n.id)) {
            if n.id == id {
                n.size = None;
            } else {
                n.position = None;
                n.size = None;
            }
        }
        for e in imp.edges.iter_mut().filter(|e| inside.contains(&e.source) || inside.contains(&e.target)) {
            e.source_handle = None;
            e.target_handle = None;
        }
    }
    let ids: HashSet<String> = imp.nodes.iter().map(|n| n.id.clone()).collect();
    let before = imp.edges.len();
    imp.edges.retain(|e| ids.contains(&e.source) && ids.contains(&e.target));
    if imp.edges.len() < before {
        imp.warnings.push(format!(
            "{} connection(s) pointed at elements that were not imported and were dropped.",
            before - imp.edges.len()
        ));
    }
    for (name, _, used) in &imp.resources {
        if !used {
            imp.warnings.push(format!("The resource '{name}' was given, but nothing in the file refers to it."));
        }
    }
    // Lanes first so they are drawn behind everything else.
    imp.nodes.sort_by_key(|n| n.role() != Role::Container);
    Ok((ProcessSource { name, description, nodes: imp.nodes, edges: imp.edges }, imp.warnings))
}

// ------------------------------------------------------------------- export

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn tg_attrs(n: &Node, native: bool) -> String {
    let mut out = String::new();
    if !native {
        let _ = write!(out, " tracegate:kind=\"{}\"", esc(&n.kind));
    }
    if let Some(t) = n.trigger {
        let _ = write!(out, " tracegate:trigger=\"{}\"", if t == Trigger::Manual { "manual" } else { "automatic" });
    }
    if let Some(a) = n.auto_complete {
        let _ = write!(out, " tracegate:autoComplete=\"{a}\"");
    }
    if !n.data.is_empty() {
        let _ = write!(out, " tracegate:data=\"{}\"", esc(&crate::snapshot::canonical(&Value::Object(n.data.clone()))));
    }
    if let Some(run) = &n.run {
        let _ = write!(out, " tracegate:run=\"{}\"", esc(&serde_json::to_string(run).unwrap_or_default()));
    }
    out
}

/// Messages, signals, errors and escalations are root elements in BPMN, referred to by id.
struct Refs {
    /// `(kind, name, id)`: each name once per kind, with the id given to it.
    list: Vec<(&'static str, String, String)>,
}

impl Refs {
    /// What a node refers to: the kind of root element and its name (for errors and escalations,
    /// the code). An event with several definitions refers to one per definition.
    fn of(n: &Node) -> Vec<(&'static str, String)> {
        let named =
            |n: &Node, kind: &'static str| Some(n.data_str(kind)).filter(|v| !v.is_empty()).map(|v| (kind, v.to_string()));
        match n.kind.as_str() {
            "bpmn:startEvent" | "bpmn:endEvent" | "bpmn:intermediateEvent" | "bpmn:boundaryEvent" => {
                n.definitions().iter().filter_map(|d| Refs::of_definition(d)).collect()
            }
            "bpmn:task" if matches!(n.data_str("task_type"), "send" | "receive") => named(n, "message").into_iter().collect(),
            _ => Vec::new(),
        }
    }

    fn of_definition(d: &Node) -> Option<(&'static str, String)> {
        let kind = match d.data_str("event_type") {
            "message" => "message",
            "signal" => "signal",
            "error" => "error",
            "escalation" => "escalation",
            _ => return None,
        };
        Some(d.data_str(kind)).filter(|v| !v.is_empty()).map(|v| (kind, v.to_string()))
    }

    fn collect(g: &Graph) -> Refs {
        let taken: HashSet<&str> = g.nodes.iter().map(|n| n.id.as_str()).chain(g.edges.iter().map(|e| e.id.as_str())).collect();
        // In a fixed order, so that the same diagram always gives the same file.
        let mut used: Vec<(&'static str, String)> = g.nodes.iter().flat_map(Refs::of).collect();
        used.sort();
        used.dedup();
        let mut list: Vec<(&'static str, String, String)> = Vec::new();
        let mut counter = 0;
        for (kind, name) in used {
            let prefix = match kind {
                "message" => "Message",
                "signal" => "Signal",
                "error" => "Error",
                _ => "Escalation",
            };
            let id = loop {
                counter += 1;
                let id = format!("{prefix}_{counter}");
                if !taken.contains(id.as_str()) {
                    break id;
                }
            };
            list.push((kind, name, id));
        }
        Refs { list }
    }

    fn find(&self, wanted: Option<(&'static str, String)>) -> Option<&str> {
        let (kind, name) = wanted?;
        self.list.iter().find(|(k, v, _)| *k == kind && *v == name).map(|(_, _, id)| id.as_str())
    }

    /// The root element a send or receive task refers to.
    fn id(&self, n: &Node) -> Option<&str> {
        self.find(Refs::of(n).into_iter().next())
    }
}

/// A formal expression as it is written to the file: Tracegate's own with a `=` in front, FEEL
/// (kept with its `=`) with its language named.
fn formal(tag: &str, text: &str) -> String {
    let text = text.trim();
    if marked_feel(text) {
        format!("<bpmn:{tag} xsi:type=\"bpmn:tFormalExpression\" language=\"feel\">{}</bpmn:{tag}>", esc(text))
    } else {
        format!("<bpmn:{tag} xsi:type=\"bpmn:tFormalExpression\">={}</bpmn:{tag}>", esc(text))
    }
}

/// The place of a name on the diagram, as BPMN writes it inside a shape or an edge.
fn label_bounds(x: &mut String, r: crate::layout::Rect) {
    let _ = writeln!(x, "        <bpmndi:BPMNLabel>");
    let _ = writeln!(
        x,
        "          <dc:Bounds x=\"{:.0}\" y=\"{:.0}\" width=\"{:.0}\" height=\"{:.0}\" />",
        r.0,
        r.1,
        (r.2 - r.0).max(1.0),
        (r.3 - r.1).max(1.0)
    );
    let _ = writeln!(x, "        </bpmndi:BPMNLabel>");
}

/// The same for a condition that may name its language (`javascript`, `python`, `groovy`, `feel`):
/// one in a scripting language is written with that language and the text as it stands.
fn formal_in(tag: &str, text: &str, language: &str) -> String {
    let language = crate::model::condition_language(language);
    if crate::model::scripted_language(&language) {
        return format!(
            "<bpmn:{tag} xsi:type=\"bpmn:tFormalExpression\" language=\"{}\">{}</bpmn:{tag}>",
            esc(&language),
            esc(text.trim())
        );
    }
    if language == "feel" && !marked_feel(text.trim()) { formal(tag, &format!("={}", text.trim())) } else { formal(tag, text) }
}

struct Export<'a> {
    g: &'a Graph,
    refs: Refs,
    x: String,
}

impl Export<'_> {
    fn role_of(&self, id: &str) -> Role {
        self.g.node(id).map(|n| n.role()).unwrap_or(Role::Passive)
    }

    /// A sequence flow needs flow nodes at both ends; everything else becomes an association.
    fn is_sequence(&self, e: &Edge) -> bool {
        // The link from a compensation boundary event to the action that undoes is an association in BPMN.
        let compensates = self.g.node(&e.source).is_some_and(|s| s.role() == Role::Boundary && s.event_type() == "compensation");
        e.is_flow() && !compensates && self.role_of(&e.source).is_flow() && self.role_of(&e.target).is_flow()
    }

    /// The sub-process whose element an edge is written into: the one both ends live in.
    fn edge_scope(&self, e: &Edge) -> Option<&str> {
        match (self.g.node(&e.source), self.g.node(&e.target)) {
            (Some(s), Some(t)) if s.parent == t.parent => s.parent.as_deref(),
            _ => None,
        }
    }

    fn has_inner(&self, n: &Node) -> bool {
        n.kind == "bpmn:subProcess" && self.g.nodes.iter().any(|c| c.parent.as_deref() == Some(n.id.as_str()))
    }

    fn tag(&self, n: &Node) -> String {
        match n.kind.as_str() {
            "bpmn:startEvent" => "startEvent".to_string(),
            "bpmn:endEvent" => "endEvent".to_string(),
            "bpmn:intermediateEvent" => {
                if n.auto_complete == Some(true) { "intermediateThrowEvent" } else { "intermediateCatchEvent" }.to_string()
            }
            "bpmn:boundaryEvent" => "boundaryEvent".to_string(),
            "bpmn:task" => {
                let t = n.data_str("task_type");
                if TASK_TYPES.contains(&t) { format!("{t}Task") } else { "task".to_string() }
            }
            "bpmn:subProcess" => {
                if n.is_transaction() {
                    "transaction"
                } else if n.is_ad_hoc() {
                    "adHocSubProcess"
                } else {
                    "subProcess"
                }
            }
            .to_string(),
            "bpmn:callActivity" => "callActivity".to_string(),
            "bpmn:exclusiveGateway" => "exclusiveGateway".to_string(),
            "bpmn:eventBasedGateway" => "eventBasedGateway".to_string(),
            "bpmn:parallelGateway" => "parallelGateway".to_string(),
            "bpmn:inclusiveGateway" => "inclusiveGateway".to_string(),
            "bpmn:complexGateway" => "complexGateway".to_string(),
            "bpmn:dataObject" => "dataObjectReference".to_string(),
            "bpmn:dataStore" => "dataStoreReference".to_string(),
            "bpmn:textAnnotation" => "textAnnotation".to_string(),
            // VSM elements: the nearest BPMN shape, with the real kind kept in tracegate:kind.
            _ if n.role().is_flow() => "task".to_string(),
            _ => "textAnnotation".to_string(),
        }
    }

    /// Everything inside one scope: the top level (`None`) or a sub-process.
    fn scope(&mut self, scope: Option<&str>, pad: &str) {
        let g = self.g;
        for n in g.nodes.iter().filter(|n| n.role() != Role::Container && n.parent.as_deref() == scope) {
            self.node(n, pad);
        }
        for e in g.edges.iter().filter(|e| e.kind != "bpmn:messageFlow") {
            if self.edge_scope(e) == scope {
                self.edge(e, pad);
            }
        }
    }

    fn node(&mut self, n: &Node, pad: &str) {
        let g = self.g;
        let native = n.kind.starts_with("bpmn:");
        let tag = self.tag(n);
        let is_event = tag.ends_with("Event");
        let is_activity = native && n.role() == Role::Action;
        let mut attrs = if tag == "textAnnotation" { String::new() } else { format!(" name=\"{}\"", esc(&n.name)) };

        // BPMN names the default flow on the gate: the one flow without a condition next to conditional ones.
        if matches!(n.role(), Role::GateExclusive | Role::GateInclusive | Role::GateComplex) {
            let outs: Vec<&Edge> = g.edges.iter().filter(|e| e.source == n.id && self.is_sequence(e)).collect();
            let plain: Vec<&&Edge> = outs.iter().filter(|e| e.condition.is_empty()).collect();
            if plain.len() == 1 && outs.len() > 1 {
                let _ = write!(attrs, " default=\"{}\"", plain[0].id);
            }
        }
        if is_event && n.needs_all() {
            attrs.push_str(" parallelMultiple=\"true\"");
        }
        if matches!(tag.as_str(), "receiveTask" | "eventBasedGateway") && n.data.get("instantiate") == Some(&json!(true)) {
            attrs.push_str(" instantiate=\"true\"");
        }
        if tag == "eventBasedGateway" && n.waits_for_every_event() {
            attrs.push_str(" eventGatewayType=\"Parallel\"");
        }
        if tag == "boundaryEvent" {
            let _ = write!(attrs, " attachedToRef=\"{}\"", n.attached_to.as_deref().unwrap_or_default());
            if n.data.get("interrupting") == Some(&json!(false)) {
                attrs.push_str(" cancelActivity=\"false\"");
            }
        }
        if is_activity && n.for_compensation() {
            attrs.push_str(" isForCompensation=\"true\"");
        }
        if tag == "subProcess" && n.is_event_sub() {
            attrs.push_str(" triggeredByEvent=\"true\"");
        }
        if tag == "startEvent" && g.starts_event_sub(n) && n.data.get("interrupting") == Some(&json!(false)) {
            attrs.push_str(" isInterrupting=\"false\"");
        }
        if tag == "adHocSubProcess" && n.data.get("cancel_remaining") == Some(&json!(false)) {
            attrs.push_str(" cancelRemainingInstances=\"false\"");
        }
        if tag == "callActivity"
            && let Some(called) = n.called_process()
        {
            let _ = write!(attrs, " calledElement=\"{}\"", esc(called));
        }
        if matches!(tag.as_str(), "sendTask" | "receiveTask")
            && let Some(id) = self.refs.id(n)
        {
            let _ = write!(attrs, " messageRef=\"{id}\"");
        }
        let assignments = match n.data.get("set") {
            // In the order the engine makes them (`Node::assignments`).
            Some(Value::Object(set)) if tag == "scriptTask" && !set.is_empty() => {
                Some(crate::model::by_name(set).iter().map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>().join("\n"))
            }
            _ => None,
        };
        // A script in another language is handed back as it came.
        let foreign = n.data.get("script").and_then(Value::as_str).filter(|_| tag == "scriptTask" && assignments.is_none());
        if assignments.is_some() {
            attrs.push_str(" scriptFormat=\"tracegate\"");
        } else if foreign.is_some() && !n.data_str("script_format").is_empty() {
            let _ = write!(attrs, " scriptFormat=\"{}\"", esc(n.data_str("script_format")));
        }

        let _ = writeln!(self.x, "{pad}<bpmn:{tag} id=\"{}\"{attrs}{}>", n.id, tg_attrs(n, native));
        if !n.description.is_empty() {
            let _ = writeln!(self.x, "{pad}  <bpmn:documentation>{}</bpmn:documentation>", esc(&n.description));
        }
        if tag == "textAnnotation" {
            let _ = writeln!(self.x, "{pad}  <bpmn:text>{}</bpmn:text>", esc(&n.name));
        }
        if n.role().is_flow() {
            let flows: Vec<&Edge> = g.edges.iter().filter(|e| self.is_sequence(e)).collect();
            for e in flows.iter().filter(|e| e.target == n.id) {
                let _ = writeln!(self.x, "{pad}  <bpmn:incoming>{}</bpmn:incoming>", e.id);
            }
            for e in flows.iter().filter(|e| e.source == n.id) {
                let _ = writeln!(self.x, "{pad}  <bpmn:outgoing>{}</bpmn:outgoing>", e.id);
            }
        }
        if is_event {
            // An event with several definitions writes each of them.
            let definitions = n.definitions();
            for (i, definition) in definitions.iter().enumerate() {
                let id = if definitions.len() == 1 { format!("{}_def", n.id) } else { format!("{}_def_{}", n.id, i + 1) };
                self.event_definition(definition, &id, pad);
            }
        }
        if is_activity {
            self.loop_characteristics(n, pad);
        }
        if let Some(script) = assignments.as_deref().or(foreign) {
            let _ = writeln!(self.x, "{pad}  <bpmn:script>{}</bpmn:script>", esc(script));
        }
        if self.has_inner(n) {
            self.scope(Some(&n.id), &format!("{pad}  "));
        }
        let condition = match tag.as_str() {
            "adHocSubProcess" => {
                Some(("completionCondition", n.data_str("completion_condition"), n.data_str("completion_language")))
            }
            "complexGateway" => Some(("activationCondition", n.data_str("activation_condition"), "")),
            _ => None,
        };
        if let Some((element, text, language)) = condition.filter(|(_, text, _)| !text.is_empty()) {
            let _ = writeln!(self.x, "{pad}  {}", formal_in(element, text, language));
        }
        let _ = writeln!(self.x, "{pad}</bpmn:{tag}>");
    }

    /// One event definition: `n` is the event, or the stand-in for one of its several definitions.
    fn event_definition(&mut self, n: &Node, id: &str, pad: &str) {
        let Some(def) = definition_tag(n.data_str("event_type")) else { return };
        let expression =
            |tag: &str, body: &str| format!("<bpmn:{tag} xsi:type=\"bpmn:tFormalExpression\">{}</bpmn:{tag}>", esc(body));
        let (attrs, inner) = match def {
            // One of cycle, date and duration, in the order the engine prefers them, in ISO 8601.
            "timer" => {
                let iso = |text: &str| {
                    if text.starts_with(['P', 'p']) {
                        return Some(text.to_string());
                    }
                    parse_duration_seconds(&json!(text)).filter(|s| *s >= 0.0).map(|seconds| format!("PT{seconds}S"))
                };
                let (cycle, date) = (n.data_str("cycle"), n.data_str("date"));
                let inner = if !cycle.is_empty() {
                    // `R3/10m` and a plain `10m` (without end) become `R3/PT600S` and `R/PT600S`.
                    // A cron expression is written as it is.
                    let cron = crate::calendar::Cron::looks_like(cycle);
                    let mut parts: Vec<String> =
                        if cron { vec![cycle.to_string()] } else { cycle.split('/').map(|p| p.trim().to_string()).collect() };
                    if !cron
                        && let Some(every) = parts.last_mut()
                        && let Some(written) = iso(every)
                    {
                        *every = written;
                    }
                    if !cron && !parts.first().is_some_and(|r| r.starts_with(['R', 'r'])) {
                        parts.insert(0, "R".into());
                    }
                    Some(expression("timeCycle", &parts.join("/")))
                } else if !date.is_empty() {
                    Some(expression("timeDate", date))
                } else {
                    let text = n.data.get("duration").map(|d| d.as_str().map(str::to_string).unwrap_or_else(|| d.to_string()));
                    text.as_deref().and_then(iso).map(|written| expression("timeDuration", &written))
                };
                (String::new(), inner)
            }
            "message" | "signal" | "error" | "escalation" => match self.refs.find(Refs::of_definition(n)) {
                Some(reference) => (format!(" {def}Ref=\"{reference}\""), None),
                None => (String::new(), None),
            },
            "link" if !n.data_str("link").is_empty() => (format!(" name=\"{}\"", esc(n.data_str("link"))), None),
            "conditional" if !n.data_str("condition").is_empty() => {
                (String::new(), Some(formal_in("condition", n.data_str("condition"), n.data_str("language"))))
            }
            "compensate" if self.g.node(n.data_str("activity")).is_some_and(|a| a.role() == Role::Action) => {
                (format!(" activityRef=\"{}\"", n.data_str("activity")), None)
            }
            _ => (String::new(), None),
        };
        match inner {
            Some(inner) => {
                let _ = writeln!(self.x, "{pad}  <bpmn:{def}EventDefinition id=\"{id}\"{attrs}>");
                let _ = writeln!(self.x, "{pad}    {inner}");
                let _ = writeln!(self.x, "{pad}  </bpmn:{def}EventDefinition>");
            }
            None => {
                let _ = writeln!(self.x, "{pad}  <bpmn:{def}EventDefinition id=\"{id}\"{attrs} />");
            }
        }
    }

    fn loop_characteristics(&mut self, n: &Node, pad: &str) {
        if let Some(multi) = n.multi_instance() {
            let mut attrs = String::new();
            if multi.sequential {
                attrs.push_str(" isSequential=\"true\"");
            }
            let _ = write!(attrs, " tracegate:collection=\"{}\"", esc(multi.collection.trim()));
            if !multi.element.trim().is_empty() {
                let _ = write!(attrs, " tracegate:element=\"{}\"", esc(multi.element.trim()));
            }
            let condition = multi.completion_condition.trim();
            if condition.is_empty() {
                let _ = writeln!(self.x, "{pad}  <bpmn:multiInstanceLoopCharacteristics id=\"{}_multi\"{attrs} />", n.id);
            } else {
                let _ = writeln!(self.x, "{pad}  <bpmn:multiInstanceLoopCharacteristics id=\"{}_multi\"{attrs}>", n.id);
                let _ = writeln!(self.x, "{pad}    {}", formal_in("completionCondition", condition, &multi.completion_language));
                let _ = writeln!(self.x, "{pad}  </bpmn:multiInstanceLoopCharacteristics>");
            }
        } else if let Some(looped) = n.loop_spec() {
            let mut attrs = String::new();
            if looped.test_before {
                attrs.push_str(" testBefore=\"true\"");
            }
            if looped.max > 0 {
                let _ = write!(attrs, " loopMaximum=\"{}\"", looped.max);
            }
            let _ = writeln!(self.x, "{pad}  <bpmn:standardLoopCharacteristics id=\"{}_loop\"{attrs}>", n.id);
            let _ = writeln!(self.x, "{pad}    {}", formal_in("loopCondition", &looped.condition, &looped.language));
            let _ = writeln!(self.x, "{pad}  </bpmn:standardLoopCharacteristics>");
        }
    }

    fn edge(&mut self, e: &Edge, pad: &str) {
        let tag = if self.is_sequence(e) { "sequenceFlow" } else { "association" };
        let mut attrs = String::new();
        if e.kind != format!("bpmn:{tag}") {
            let _ = write!(attrs, " tracegate:kind=\"{}\"", esc(&e.kind));
        }
        if !e.data.is_empty() {
            let _ = write!(attrs, " tracegate:data=\"{}\"", esc(&crate::snapshot::canonical(&Value::Object(e.data.clone()))));
        }
        // `name` is not a BPMN attribute of associations, so their label travels in the extension namespace.
        let name_attr = match (e.name.is_empty(), tag) {
            (true, _) => String::new(),
            (false, "sequenceFlow") => format!(" name=\"{}\"", esc(&e.name)),
            (false, _) => format!(" tracegate:name=\"{}\"", esc(&e.name)),
        };
        let condition = if tag == "sequenceFlow" { e.condition.as_str() } else { "" };
        if e.description.is_empty() && condition.is_empty() {
            let _ = writeln!(
                self.x,
                "{pad}<bpmn:{tag} id=\"{}\"{name_attr} sourceRef=\"{}\" targetRef=\"{}\"{attrs} />",
                e.id, e.source, e.target
            );
        } else {
            let _ = writeln!(
                self.x,
                "{pad}<bpmn:{tag} id=\"{}\"{name_attr} sourceRef=\"{}\" targetRef=\"{}\"{attrs}>",
                e.id, e.source, e.target
            );
            if !e.description.is_empty() {
                let _ = writeln!(self.x, "{pad}  <bpmn:documentation>{}</bpmn:documentation>", esc(&e.description));
            }
            if !condition.is_empty() {
                // A language the flow names itself is written with the text as it stands.
                let language = e.language();
                if language.is_empty() {
                    let _ = writeln!(self.x, "{pad}  {}", formal("conditionExpression", condition));
                } else {
                    let _ = writeln!(
                        self.x,
                        "{pad}  <bpmn:conditionExpression xsi:type=\"bpmn:tFormalExpression\" language=\"{}\">{}</bpmn:conditionExpression>",
                        esc(&language),
                        esc(condition)
                    );
                }
            }
            let _ = writeln!(self.x, "{pad}</bpmn:{tag}>");
        }
    }
}

/// Whether anything in the diagram makes the engine do something by itself.
fn executes(g: &Graph) -> bool {
    g.edges.iter().any(|e| !e.condition.is_empty())
        || g.nodes.iter().any(|n| {
            n.run().is_some()
                || n.role() == Role::Boundary
                || n.role() == Role::GateEvent
                || g.is_scope(n)
                || n.called_process().is_some()
                || n.multi_instance().is_some()
                || n.loop_spec().is_some()
                || !n.assignments().is_empty()
                || n.decision().is_some()
                || n.sends_message().is_some()
                || n.role() == Role::GateComplex
                || n.timer().is_some()
                || n.is_multiple()
                || !n.data_str("decision_ref").is_empty()
                || !n.data_str("script").is_empty()
                || n.waits_for_message().is_some()
                || n.waits_for_signal().is_some()
                || (n.throws() && !n.event_type().is_empty())
                || matches!(n.event_type(), "conditional" | "link")
        })
}

pub fn export(p: &Process) -> String {
    let g = &p.graph;
    let pools: Vec<&Node> =
        g.nodes.iter().filter(|n| n.role() == Role::Container && n.data.get("pool") == Some(&json!(true))).collect();
    let lanes: Vec<&Node> =
        g.nodes.iter().filter(|n| n.role() == Role::Container && n.data.get("pool") != Some(&json!(true))).collect();
    let is_message = |e: &Edge| e.kind == "bpmn:messageFlow";
    let collaboration = !pools.is_empty() || !lanes.is_empty() || g.edges.iter().any(is_message);
    let process_id = format!("Process_{}", sid(&p.id));

    let mut out = Export { g, refs: Refs::collect(g), x: String::new() };
    let _ = writeln!(out.x, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _ = writeln!(
        out.x,
        "<bpmn:definitions xmlns:bpmn=\"http://www.omg.org/spec/BPMN/20100524/MODEL\" xmlns:bpmndi=\"http://www.omg.org/spec/BPMN/20100524/DI\" xmlns:dc=\"http://www.omg.org/spec/DD/20100524/DC\" xmlns:di=\"http://www.omg.org/spec/DD/20100524/DI\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:tracegate=\"{NS_TG}\" id=\"Definitions_{}\" targetNamespace=\"http://bpmn.io/schema/bpmn\" exporter=\"Tracegate\" exporterVersion=\"{}\">",
        sid(&p.id),
        env!("CARGO_PKG_VERSION")
    );
    // What events refer to by name is defined once, here, and referred to by id.
    for (kind, name, id) in &out.refs.list {
        let line = match *kind {
            "error" => format!("  <bpmn:error id=\"{id}\" name=\"{0}\" errorCode=\"{0}\" />", esc(name)),
            "escalation" => format!("  <bpmn:escalation id=\"{id}\" name=\"{0}\" escalationCode=\"{0}\" />", esc(name)),
            other => format!("  <bpmn:{other} id=\"{id}\" name=\"{}\" />", esc(name)),
        };
        out.x.push_str(&line);
        out.x.push('\n');
    }

    let synthetic_pool = collaboration && pools.is_empty();
    if collaboration {
        let _ = writeln!(out.x, "  <bpmn:collaboration id=\"Collaboration_1\">");
        if synthetic_pool {
            let _ = writeln!(
                out.x,
                "    <bpmn:participant id=\"Participant_1\" name=\"{}\" processRef=\"{process_id}\" tracegate:synthetic=\"true\" />",
                esc(&p.name)
            );
        }
        for (i, pool) in pools.iter().enumerate() {
            let process_ref = if i == 0 { format!(" processRef=\"{process_id}\"") } else { String::new() };
            let _ = writeln!(
                out.x,
                "    <bpmn:participant id=\"{}\" name=\"{}\"{process_ref}{} />",
                pool.id,
                esc(&pool.name),
                tg_attrs(pool, true)
            );
        }
        for e in g.edges.iter().filter(|e| is_message(e)) {
            let data = match e.data.is_empty() {
                true => String::new(),
                false => format!(" tracegate:data=\"{}\"", esc(&crate::snapshot::canonical(&Value::Object(e.data.clone())))),
            };
            let _ = writeln!(
                out.x,
                "    <bpmn:messageFlow id=\"{}\" name=\"{}\" sourceRef=\"{}\" targetRef=\"{}\"{data} />",
                e.id,
                esc(&e.name),
                e.source,
                e.target
            );
        }
        let _ = writeln!(out.x, "  </bpmn:collaboration>");
    }

    let _ = writeln!(out.x, "  <bpmn:process id=\"{process_id}\" name=\"{}\" isExecutable=\"{}\">", esc(&p.name), executes(g));
    if !p.description.is_empty() {
        let _ = writeln!(out.x, "    <bpmn:documentation>{}</bpmn:documentation>", esc(&p.description));
    }
    if !lanes.is_empty() {
        let _ = writeln!(out.x, "    <bpmn:laneSet id=\"LaneSet_1\">");
        for lane in &lanes {
            let (lp, ls) = (lane.position.unwrap_or(Position { x: 0.0, y: 0.0 }), lane.size());
            let _ = writeln!(out.x, "      <bpmn:lane id=\"{}\" name=\"{}\">", lane.id, esc(&lane.name));
            // A lane lists the top-level steps drawn in it; what is inside a sub-process belongs to that.
            for n in g.flow_nodes().into_iter().filter(|n| n.parent.is_none()) {
                let c = n.center();
                if c.x >= lp.x && c.x <= lp.x + ls.width && c.y >= lp.y && c.y <= lp.y + ls.height {
                    let _ = writeln!(out.x, "        <bpmn:flowNodeRef>{}</bpmn:flowNodeRef>", n.id);
                }
            }
            let _ = writeln!(out.x, "      </bpmn:lane>");
        }
        let _ = writeln!(out.x, "    </bpmn:laneSet>");
    }
    out.scope(None, "    ");
    let has_inner: HashSet<&str> = g.nodes.iter().filter(|n| out.has_inner(n)).map(|n| n.id.as_str()).collect();
    let mut x = out.x;
    let _ = writeln!(x, "  </bpmn:process>");

    let plane = if collaboration { "Collaboration_1".to_string() } else { process_id };
    let _ = writeln!(x, "  <bpmndi:BPMNDiagram id=\"BPMNDiagram_1\">");
    let _ = writeln!(x, "    <bpmndi:BPMNPlane id=\"BPMNPlane_1\" bpmnElement=\"{plane}\">");
    if synthetic_pool {
        // A pool that encloses the whole diagram, because BPMN lanes must live inside one.
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for n in &g.nodes {
            let (q, s) = (n.position.unwrap_or(Position { x: 0.0, y: 0.0 }), n.size());
            x0 = x0.min(q.x);
            y0 = y0.min(q.y);
            x1 = x1.max(q.x + s.width);
            y1 = y1.max(q.y + s.height);
        }
        let _ =
            writeln!(x, "      <bpmndi:BPMNShape id=\"Participant_1_di\" bpmnElement=\"Participant_1\" isHorizontal=\"true\">");
        let _ = writeln!(
            x,
            "        <dc:Bounds x=\"{:.0}\" y=\"{:.0}\" width=\"{:.0}\" height=\"{:.0}\" />",
            x0 - 60.0,
            y0 - 30.0,
            x1 - x0 + 90.0,
            y1 - y0 + 60.0
        );
        let _ = writeln!(x, "      </bpmndi:BPMNShape>");
    }
    let drawing = crate::layout::drawing(g);
    for n in &g.nodes {
        let (q, s) = (n.position.unwrap_or(Position { x: 0.0, y: 0.0 }), n.size());
        let extra = match n.role() {
            Role::Container => " isHorizontal=\"true\"",
            Role::GateExclusive => " isMarkerVisible=\"true\"",
            _ if has_inner.contains(n.id.as_str()) => " isExpanded=\"true\"",
            _ => "",
        };
        let _ = writeln!(x, "      <bpmndi:BPMNShape id=\"{}_di\" bpmnElement=\"{}\"{extra}>", n.id, n.id);
        let _ = writeln!(
            x,
            "        <dc:Bounds x=\"{:.0}\" y=\"{:.0}\" width=\"{:.0}\" height=\"{:.0}\" />",
            q.x, q.y, s.width, s.height
        );
        // Where the diagram writes the name of an event or a gate, so that other tools write it there too.
        if let Some(r) = drawing.name_boxes.get(&n.id).filter(|_| !n.name.trim().is_empty()) {
            label_bounds(&mut x, *r);
        }
        let _ = writeln!(x, "      </bpmndi:BPMNShape>");
    }
    // The waypoints of an edge are the corners of the line the diagram draws for it.
    for e in &g.edges {
        let Some(line) = drawing.lines.get(&e.id) else { continue };
        let _ = writeln!(x, "      <bpmndi:BPMNEdge id=\"{}_di\" bpmnElement=\"{}\">", e.id, e.id);
        for [px, py] in line {
            let _ = writeln!(x, "        <di:waypoint x=\"{px:.0}\" y=\"{py:.0}\" />");
        }
        if let Some(r) = drawing.label_boxes.get(&e.id).filter(|_| !e.name.trim().is_empty()) {
            label_bounds(&mut x, *r);
        }
        let _ = writeln!(x, "      </bpmndi:BPMNEdge>");
    }
    let _ = writeln!(x, "    </bpmndi:BPMNPlane>");
    let _ = writeln!(x, "  </bpmndi:BPMNDiagram>");
    let _ = writeln!(x, "</bpmn:definitions>");
    x
}
