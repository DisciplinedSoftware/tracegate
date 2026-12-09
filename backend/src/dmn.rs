//! DMN files: decisions that are kept outside a process and asked by name.
//!
//! `import` reads DMN 1.1 to 1.5 XML into a model that is plain JSON, so that it can be stored;
//! `evaluate` works a decision of that model out for a set of variables. A decision that
//! requires other decisions has them worked out first; their results are there under their names.
//!
//! The model:
//!
//! ```text
//! { "id", "name", "namespace",
//!   "imports":   [ { "name", "namespace" } ],          (other DMN files, each under a name)
//!   "imported":  { namespace: model },                 (put there by `link`, never stored)
//!   "types":     [ { "name", "base": "number" | another type, "collection": bool,
//!                    "allowed": "unary tests", "components": [ type... ],
//!                    "function": bool, "output": type of what the function gives } ],
//!   "inputs":    [ { "id", "name", "type" } ],
//!   "decisions": [ { "id", "name", "variable", "type", "question"?,
//!                    "requires": { "decisions": [id], "inputs": [id], "knowledge": [id] },
//!                    "logic": logic | null } ],
//!   "knowledge": [ { "id", "name", "type", "params": [ { "name", "type" } ], "requires": {...}, "logic" } ],
//!   "services":  [ { "id", "name", "type", "outputs": [id], "encapsulated": [id],
//!                    "input_decisions": [id], "input_data": [id] } ] }
//! ```
//!
//! and `logic` is one of
//!
//! ```text
//! { "kind": "literal", "text": "a FEEL expression", "type" }
//! { "kind": "table", "table": { a decision table of `crate::decision` with language feel, shape dmn } }
//! { "kind": "context", "entries": [ { "name" | null, "type", "value": logic } ] }   (an entry without a name is the result)
//! { "kind": "invocation", "call": logic, "bindings": [ { "name", "value": logic } ] }
//! { "kind": "list", "items": [ logic ] }
//! { "kind": "relation", "columns": [ name ], "rows": [ [ logic ] ] }
//! { "kind": "function", "params": [ { "name", "type" } ], "body": logic, "external": bool }
//! { "kind": "conditional", "condition": logic, "then": logic, "otherwise": logic }
//! { "kind": "filter", "list": logic, "matching": logic }
//! { "kind": "for" | "some" | "every", "variable", "list": logic, "body": logic }
//! ```
//!
//! A file may import others. What an import brings is used under the import's name: a required
//! decision of the file imported as `b` is `b.Its Name`, a type `b.tType`, a business knowledge
//! model `b.Its Name(...)`, and the input data of that file is read from the variables under
//! `b` (`{ "b": { "Its Input": 1 } }`). An import without a name brings everything without a
//! prefix. Files find each other by namespace: `link` attaches to a model every file it imports,
//! and those they import, from wherever models are kept. It is done when a decision is asked,
//! not when a file is read, so files may arrive in any order. A value that the caller gives
//! under the import's name for a decision of the imported file (`{ "b": { "Its Decision": 5 } }`)
//! stands for that decision: it is not worked out. (The compatibility kit asks for this, in
//! 1162-import-same-name; a value named like a decision of the file itself does not replace it.)
//!
//! Functions in Java are worked out for the methods `crate::feel` emulates. Not followed:
//! imports of other things than DMN files, PMML, and expressions in a language other than FEEL.
//! They are reported as warnings by `import`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};

use crate::feel::{self, Func, Scope, Type, Value};

type Vars = Map<String, Json>;
type Xml<'a, 'i> = roxmltree::Node<'a, 'i>;

const MAX_DEPTH: usize = 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Model {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    namespace: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    imports: Vec<Import>,
    /// The files this one imports, and those they import, by namespace. Put there by `link`.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    imported: Map<String, Json>,
    #[serde(default)]
    types: Vec<ItemType>,
    #[serde(default)]
    inputs: Vec<Input>,
    #[serde(default)]
    decisions: Vec<Decision>,
    #[serde(default)]
    knowledge: Vec<Knowledge>,
    #[serde(default)]
    services: Vec<Service>,
}

/// Another DMN file, and the name under which what it defines is used here.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Import {
    #[serde(default)]
    name: String,
    namespace: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ItemType {
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    base: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    collection: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    allowed: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    components: Vec<ItemType>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    function: bool,
    /// For the type of a function: the type of what it gives.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    output: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Input {
    id: String,
    name: String,
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Requires {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    decisions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    knowledge: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Decision {
    id: String,
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    variable: String,
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    question: String,
    #[serde(default)]
    requires: Requires,
    #[serde(default)]
    logic: Option<Logic>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Param {
    name: String,
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Knowledge {
    id: String,
    name: String,
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(default)]
    params: Vec<Param>,
    #[serde(default)]
    requires: Requires,
    #[serde(default)]
    logic: Option<Logic>,
    /// The function is written in another language: `logic` names it (a Java class and method).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    external: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Service {
    id: String,
    name: String,
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(default)]
    outputs: Vec<String>,
    #[serde(default)]
    encapsulated: Vec<String>,
    #[serde(default)]
    input_decisions: Vec<String>,
    #[serde(default)]
    input_data: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    name: Option<String>,
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    kind: String,
    value: Logic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Binding {
    name: String,
    value: Logic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Logic {
    Literal {
        text: String,
        #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
        kind: String,
    },
    Table {
        table: Json,
    },
    Context {
        entries: Vec<Entry>,
    },
    Invocation {
        call: Box<Logic>,
        bindings: Vec<Binding>,
    },
    List {
        items: Vec<Logic>,
    },
    Relation {
        columns: Vec<String>,
        rows: Vec<Vec<Logic>>,
    },
    Function {
        params: Vec<Param>,
        body: Option<Box<Logic>>,
        #[serde(default)]
        external: bool,
    },
    Conditional {
        condition: Box<Logic>,
        then: Box<Logic>,
        otherwise: Box<Logic>,
    },
    Filter {
        list: Box<Logic>,
        matching: Box<Logic>,
    },
    For {
        variable: String,
        list: Box<Logic>,
        body: Box<Logic>,
    },
    Some {
        variable: String,
        list: Box<Logic>,
        body: Box<Logic>,
    },
    Every {
        variable: String,
        list: Box<Logic>,
        body: Box<Logic>,
    },
}

// -------------------------------------------------------------------- reading

fn local<'a>(x: &Xml<'a, '_>) -> &'a str {
    x.tag_name().name()
}

fn elements<'a, 'i>(x: Xml<'a, 'i>) -> impl Iterator<Item = Xml<'a, 'i>> {
    x.children().filter(|c| c.is_element())
}

fn child<'a, 'i>(x: Xml<'a, 'i>, name: &str) -> Option<Xml<'a, 'i>> {
    elements(x).find(|c| local(c) == name)
}

/// An attribute by its local name, whatever its namespace.
fn attr<'a>(x: Xml<'a, '_>, name: &str) -> &'a str {
    x.attributes().find(|a| a.name() == name).map(|a| a.value()).unwrap_or_default()
}

fn text_of(x: Xml) -> String {
    child(x, "text").and_then(|t| t.text()).unwrap_or_default().trim().to_string()
}

/// A reference as it is kept: the id (what follows the `#`), or `namespace#id` when it points
/// into another file.
fn href(x: Xml, own: &str) -> String {
    let h = attr(x, "href");
    match h.rsplit_once('#') {
        Some((namespace, id)) if !namespace.is_empty() && namespace != own => format!("{namespace}#{id}"),
        Some((_, id)) => id.to_string(),
        None => h.to_string(),
    }
}

/// A kept reference as the namespace it points into (empty: this file) and the id there.
fn parts(reference: &str) -> (&str, &str) {
    reference.rsplit_once('#').unwrap_or(("", reference))
}

const EXPRESSIONS: &[&str] = &[
    "literalExpression",
    "decisionTable",
    "context",
    "invocation",
    "list",
    "relation",
    "functionDefinition",
    "conditional",
    "filter",
    "for",
    "some",
    "every",
];

struct Reader {
    warnings: Vec<String>,
    /// The namespace of the file that is read.
    namespace: String,
}

impl Reader {
    fn warn(&mut self, text: String) {
        if !self.warnings.contains(&text) {
            self.warnings.push(text);
        }
    }

    fn item_type(&mut self, x: Xml) -> ItemType {
        let base = child(x, "typeRef").and_then(|t| t.text()).map(str::trim).unwrap_or_else(|| attr(x, "typeRef")).to_string();
        let allowed = child(x, "allowedValues").or_else(|| child(x, "typeConstraint")).map(text_of).unwrap_or_default();
        ItemType {
            name: attr(x, "name").to_string(),
            base,
            collection: attr(x, "isCollection") == "true",
            allowed,
            components: elements(x).filter(|c| local(c) == "itemComponent").map(|c| self.item_type(c)).collect(),
            function: child(x, "functionItem").is_some(),
            output: child(x, "functionItem").map(|f| attr(f, "outputTypeRef").to_string()).unwrap_or_default(),
        }
    }

    fn requires(&mut self, x: Xml) -> Requires {
        let mut out = Requires::default();
        for requirement in elements(x) {
            for target in elements(requirement) {
                match (local(&requirement), local(&target)) {
                    ("informationRequirement", "requiredDecision") => out.decisions.push(href(target, &self.namespace)),
                    ("informationRequirement", "requiredInput") => out.inputs.push(href(target, &self.namespace)),
                    ("knowledgeRequirement", "requiredKnowledge") => out.knowledge.push(href(target, &self.namespace)),
                    _ => {}
                }
            }
        }
        out
    }

    fn params(&mut self, x: Xml) -> Vec<Param> {
        elements(x)
            .filter(|c| local(c) == "formalParameter")
            .map(|p| Param { name: attr(p, "name").to_string(), kind: attr(p, "typeRef").to_string() })
            .collect()
    }

    /// The expression among the children of `x`, if there is one.
    fn logic_in(&mut self, x: Xml, owner: &str) -> Option<Logic> {
        let found = elements(x).find(|c| EXPRESSIONS.contains(&local(c)))?;
        Some(self.logic(found, owner))
    }

    fn logic_or_null(&mut self, x: Option<Xml>, owner: &str) -> Logic {
        x.and_then(|x| self.logic_in(x, owner)).unwrap_or(Logic::Literal { text: String::new(), kind: String::new() })
    }

    fn logic(&mut self, x: Xml, owner: &str) -> Logic {
        let language = attr(x, "expressionLanguage");
        if !language.is_empty() && !language.to_ascii_lowercase().contains("feel") {
            self.warn(format!("'{owner}' has an expression in '{language}', which is read as FEEL"));
        }
        match local(&x) {
            "literalExpression" => {
                if child(x, "importedValues").is_some() {
                    self.warn(format!("'{owner}' takes a value from another file, which is not followed"));
                }
                Logic::Literal { text: text_of(x), kind: attr(x, "typeRef").to_string() }
            }
            "decisionTable" => Logic::Table { table: self.table(x, owner) },
            "context" => Logic::Context {
                entries: elements(x)
                    .filter(|c| local(c) == "contextEntry")
                    .map(|entry| {
                        let variable = child(entry, "variable");
                        Entry {
                            name: variable.map(|v| attr(v, "name").to_string()),
                            kind: variable.map(|v| attr(v, "typeRef").to_string()).unwrap_or_default(),
                            value: self.logic_or_null(Some(entry), owner),
                        }
                    })
                    .collect(),
            },
            "invocation" => {
                let call = elements(x).find(|c| EXPRESSIONS.contains(&local(c))).map(|c| self.logic(c, owner));
                Logic::Invocation {
                    call: Box::new(call.unwrap_or(Logic::Literal { text: String::new(), kind: String::new() })),
                    bindings: elements(x)
                        .filter(|c| local(c) == "binding")
                        .map(|b| Binding {
                            name: child(b, "parameter").map(|p| attr(p, "name").to_string()).unwrap_or_default(),
                            value: self.logic_or_null(Some(b), owner),
                        })
                        .collect(),
                }
            }
            "list" => Logic::List {
                items: elements(x).filter(|c| EXPRESSIONS.contains(&local(c))).map(|c| self.logic(c, owner)).collect(),
            },
            "relation" => Logic::Relation {
                columns: elements(x).filter(|c| local(c) == "column").map(|c| attr(c, "name").to_string()).collect(),
                rows: elements(x)
                    .filter(|c| local(c) == "row")
                    .map(|row| elements(row).filter(|c| EXPRESSIONS.contains(&local(c))).map(|c| self.logic(c, owner)).collect())
                    .collect(),
            },
            "functionDefinition" => {
                let external = self.external(x, owner);
                Logic::Function { params: self.params(x), body: self.logic_in(x, owner).map(Box::new), external }
            }
            "conditional" => Logic::Conditional {
                condition: Box::new(self.logic_or_null(child(x, "if"), owner)),
                then: Box::new(self.logic_or_null(child(x, "then"), owner)),
                otherwise: Box::new(self.logic_or_null(child(x, "else"), owner)),
            },
            "filter" => Logic::Filter {
                list: Box::new(self.logic_or_null(child(x, "in"), owner)),
                matching: Box::new(self.logic_or_null(child(x, "match"), owner)),
            },
            kind @ ("for" | "some" | "every") => {
                let variable = attr(x, "iteratorVariable").to_string();
                let list = Box::new(self.logic_or_null(child(x, "in"), owner));
                let body = Box::new(self.logic_or_null(child(x, if kind == "for" { "return" } else { "satisfies" }), owner));
                match kind {
                    "for" => Logic::For { variable, list, body },
                    "some" => Logic::Some { variable, list, body },
                    _ => Logic::Every { variable, list, body },
                }
            }
            _ => Logic::Literal { text: String::new(), kind: String::new() },
        }
    }

    /// Whether a function is written in another language than FEEL. Says so when it will not be
    /// called: only Java methods that Tracegate works out itself are.
    fn external(&mut self, x: Xml, owner: &str) -> bool {
        let kind = attr(x, "kind");
        if kind.is_empty() || kind.eq_ignore_ascii_case("FEEL") {
            return false;
        }
        // A Java function is boxed as a context that names the class and the method.
        let named = |name: &str| -> Option<String> {
            let entry = elements(child(x, "context")?)
                .find(|e| local(e) == "contextEntry" && child(*e, "variable").is_some_and(|v| attr(v, "name") == name))?;
            let text = text_of(child(entry, "literalExpression")?);
            Some(text.trim().strip_prefix('"')?.strip_suffix('"')?.to_string())
        };
        match (kind.eq_ignore_ascii_case("Java"), named("class"), named("method signature")) {
            (true, Some(class), Some(method)) if feel::java_emulated(&class, &method) => {}
            (true, Some(class), Some(method)) => self.warn(format!(
                "'{owner}' calls the Java method {method} of {class}, which Tracegate does not emulate: it gives null"
            )),
            _ => self.warn(format!("'{owner}' has a function in {kind}, which is not called: it gives null")),
        }
        true
    }

    /// A decision table in the form `crate::decision` evaluates.
    fn table(&mut self, x: Xml, owner: &str) -> Json {
        let policy = match attr(x, "hitPolicy").to_ascii_uppercase().as_str() {
            "" | "UNIQUE" => "unique",
            "FIRST" => "first",
            "PRIORITY" => "priority",
            "ANY" => "any",
            "COLLECT" => "collect",
            "RULE ORDER" => "rule_order",
            "OUTPUT ORDER" => "output_order",
            other => {
                self.warn(format!("'{owner}' has the hit policy '{other}', which is read as unique"));
                "unique"
            }
        };
        let aggregation = attr(x, "aggregation").to_ascii_lowercase();
        let inputs: Vec<Json> = elements(x)
            .filter(|c| local(c) == "input")
            .map(|input| {
                let mut out = Map::new();
                out.insert("expression".into(), json!(child(input, "inputExpression").map(text_of).unwrap_or_default()));
                if !attr(input, "label").is_empty() {
                    out.insert("label".into(), json!(attr(input, "label")));
                }
                Json::Object(out)
            })
            .collect();
        let outputs: Vec<Xml> = elements(x).filter(|c| local(c) == "output").collect();
        let single = outputs.len() == 1;
        let outputs: Vec<Json> = outputs
            .iter()
            .enumerate()
            .map(|(i, output)| {
                let name = match attr(*output, "name") {
                    "" if single => owner.to_string(),
                    "" => format!("output{}", i + 1),
                    given => given.to_string(),
                };
                let mut out = Map::new();
                out.insert("name".into(), json!(name));
                // The possible values, best first, are written as a list of unary tests.
                let values = child(*output, "outputValues").map(text_of).unwrap_or_default();
                if !values.is_empty() {
                    match feel::evaluate(&format!("[{values}]"), &Map::new()) {
                        Ok(Json::Array(list)) => {
                            out.insert("values".into(), Json::Array(list));
                        }
                        _ => self.warn(format!("the possible values of output '{name}' of '{owner}' could not be read")),
                    }
                }
                let default = child(*output, "defaultOutputEntry").map(text_of).unwrap_or_default();
                if !default.is_empty() {
                    out.insert("default".into(), json!(default));
                }
                Json::Object(out)
            })
            .collect();
        let rules: Vec<Json> = elements(x)
            .filter(|c| local(c) == "rule")
            .map(|rule| {
                let cells = |name: &str| -> Vec<Json> {
                    elements(rule).filter(|c| local(c) == name).map(|c| json!(text_of(c))).collect()
                };
                let mut out = Map::new();
                out.insert("when".into(), Json::Array(cells("inputEntry")));
                out.insert("then".into(), Json::Array(cells("outputEntry")));
                let description = child(rule, "description").and_then(|d| d.text()).unwrap_or_default().trim();
                if !description.is_empty() {
                    out.insert("description".into(), json!(description));
                }
                Json::Object(out)
            })
            .collect();
        let mut table = Map::new();
        table.insert("name".into(), json!(owner));
        table.insert("language".into(), json!("feel"));
        table.insert("shape".into(), json!("dmn"));
        table.insert("hit_policy".into(), json!(policy));
        if !aggregation.is_empty() {
            table.insert("aggregation".into(), json!(aggregation));
        }
        table.insert("inputs".into(), Json::Array(inputs));
        table.insert("outputs".into(), Json::Array(outputs));
        table.insert("rules".into(), Json::Array(rules));
        let table = Json::Object(table);
        if let Err(problem) = crate::decision::check(&table) {
            self.warn(format!("the decision table of '{owner}' has a problem: {problem}"));
        }
        table
    }
}

/// Reads a DMN file. Gives the model and what in it will not be evaluated.
pub fn import(xml: &str) -> Result<(Json, Vec<String>), String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("the file is not well-formed XML: {e}"))?;
    let root = doc.root_element();
    if local(&root) != "definitions" {
        return Err(format!("this is not a DMN file: its outermost element is '{}', not 'definitions'", local(&root)));
    }
    let mut reader = Reader { warnings: Vec::new(), namespace: attr(root, "namespace").to_string() };
    let mut model = Model {
        id: attr(root, "id").to_string(),
        name: attr(root, "name").to_string(),
        namespace: attr(root, "namespace").to_string(),
        ..Model::default()
    };
    for x in elements(root) {
        let (id, name) = (attr(x, "id").to_string(), attr(x, "name").to_string());
        match local(&x) {
            "import" => {
                let (kind, namespace) = (attr(x, "importType"), attr(x, "namespace").to_string());
                // The kind of a DMN file is the namespace of DMN itself: .../spec/DMN/<date>/MODEL/.
                if kind.is_empty() || kind.to_ascii_uppercase().contains("/DMN/") {
                    model.imports.push(Import { name, namespace });
                } else {
                    reader.warn(format!(
                        "the file imports '{}' of the kind {kind}, which is not a DMN file and is not followed",
                        if name.is_empty() { &namespace } else { &name }
                    ));
                }
            }
            "itemDefinition" => model.types.push(reader.item_type(x)),
            "inputData" => {
                let kind = child(x, "variable").map(|v| attr(v, "typeRef").to_string()).unwrap_or_default();
                model.inputs.push(Input { id, name, kind });
            }
            "decision" => {
                let variable = child(x, "variable");
                let logic = reader.logic_in(x, &name);
                if logic.is_none() {
                    reader.warn(format!("the decision '{name}' has no logic: it gives null"));
                }
                model.decisions.push(Decision {
                    variable: variable.map(|v| attr(v, "name").to_string()).filter(|v| *v != name).unwrap_or_default(),
                    kind: variable.map(|v| attr(v, "typeRef").to_string()).unwrap_or_default(),
                    question: child(x, "question").and_then(|q| q.text()).unwrap_or_default().trim().to_string(),
                    requires: reader.requires(x),
                    logic,
                    id,
                    name,
                });
            }
            "businessKnowledgeModel" => {
                let encapsulated = child(x, "encapsulatedLogic");
                let (params, logic, external) = match encapsulated {
                    Some(e) => {
                        let external = reader.external(e, &name);
                        (reader.params(e), reader.logic_in(e, &name), external)
                    }
                    None => (Vec::new(), None, false),
                };
                let kind = child(x, "variable").map(|v| attr(v, "typeRef").to_string()).unwrap_or_default();
                model.knowledge.push(Knowledge { requires: reader.requires(x), kind, params, logic, external, id, name });
            }
            "decisionService" => {
                let own = reader.namespace.clone();
                let refs =
                    |tag: &str| -> Vec<String> { elements(x).filter(|c| local(c) == tag).map(|c| href(c, &own)).collect() };
                model.services.push(Service {
                    kind: child(x, "variable").map(|v| attr(v, "typeRef").to_string()).unwrap_or_default(),
                    outputs: refs("outputDecision"),
                    encapsulated: refs("encapsulatedDecision"),
                    input_decisions: refs("inputDecision"),
                    input_data: refs("inputData"),
                    id,
                    name,
                });
            }
            _ => {}
        }
    }
    if model.decisions.is_empty() {
        let holds =
            !(model.imports.is_empty() && model.inputs.is_empty() && model.types.is_empty() && model.knowledge.is_empty());
        reader.warn(if holds {
            "the file has no decision of its own: what it defines is for the files that import it".into()
        } else {
            "the file has no decision".into()
        });
    }
    let model = serde_json::to_value(&model).map_err(|e| e.to_string())?;
    Ok((model, reader.warnings))
}

/// The decisions of a model: id and name.
pub fn decisions(model: &Json) -> Vec<(String, String)> {
    let list = model.get("decisions").and_then(Json::as_array).cloned().unwrap_or_default();
    list.iter()
        .map(|d| (d["id"].as_str().unwrap_or_default().to_string(), d["name"].as_str().unwrap_or_default().to_string()))
        .collect()
}

// ------------------------------------------------------------------- imports

fn imports_of(model: &Json) -> Vec<(String, String)> {
    let list = model.get("imports").and_then(Json::as_array).cloned().unwrap_or_default();
    list.iter()
        .map(|i| (i["name"].as_str().unwrap_or_default().to_string(), i["namespace"].as_str().unwrap_or_default().to_string()))
        .collect()
}

fn namespace_of(model: &Json) -> &str {
    model.get("namespace").and_then(Json::as_str).unwrap_or_default()
}

/// A model with every file it imports, and every file those import, attached under `imported`
/// by namespace. `find` gives the model that is kept for a namespace, if there is one. A file
/// that is not found is left out: `missing_imports` says which.
pub fn link(model: &Json, find: &dyn Fn(&str) -> Option<Json>) -> Json {
    let mut found = Map::new();
    let mut wanted: Vec<String> = imports_of(model).into_iter().map(|(_, namespace)| namespace).collect();
    while let Some(namespace) = wanted.pop() {
        if namespace.is_empty() || namespace == namespace_of(model) || found.contains_key(&namespace) || found.len() >= 200 {
            continue;
        }
        if let Some(mut other) = find(&namespace) {
            if let Some(object) = other.as_object_mut() {
                object.remove("imported");
            }
            wanted.extend(imports_of(&other).into_iter().map(|(_, namespace)| namespace));
            found.insert(namespace, other);
        }
    }
    let mut out = model.clone();
    if let Some(object) = out.as_object_mut() {
        object.remove("imported");
        if !found.is_empty() {
            object.insert("imported".into(), Json::Object(found));
        }
    }
    out
}

/// The imports of a linked model, and of the files it imports, whose file is not there: the
/// name each is imported under and its namespace.
pub fn missing_imports(linked: &Json) -> Vec<(String, String)> {
    let present = |namespace: &str| namespace == namespace_of(linked) || linked["imported"].get(namespace).is_some();
    let mut out: Vec<(String, String)> = Vec::new();
    let others = linked["imported"].as_object().map(|o| o.values().collect::<Vec<_>>()).unwrap_or_default();
    for model in std::iter::once(linked).chain(others) {
        for (name, namespace) in imports_of(model) {
            if !present(&namespace) && !out.iter().any(|(_, known)| *known == namespace) {
                out.push((name, namespace));
            }
        }
    }
    out
}

/// The names of the imports that lead from a linked model to the file with that namespace, the
/// shortest way: under these names, one inside the other, the variables for the input data of
/// that file are given. Empty for the model itself and for what is imported without a name.
pub fn import_path(linked: &Json, namespace: &str) -> Option<Vec<String>> {
    let mut seen = vec![namespace_of(linked).to_string()];
    let mut queue: std::collections::VecDeque<(String, Vec<String>)> = [(namespace_of(linked).to_string(), Vec::new())].into();
    while let Some((at, path)) = queue.pop_front() {
        if at == namespace {
            return Some(path);
        }
        let model = if at == namespace_of(linked) { linked } else { linked["imported"].get(&at)? };
        for (name, next) in imports_of(model) {
            if !seen.contains(&next) && (next == namespace_of(linked) || linked["imported"].get(&next).is_some()) {
                seen.push(next.clone());
                let mut longer = path.clone();
                if !name.is_empty() {
                    longer.push(name);
                }
                queue.push_back((next, longer));
            }
        }
    }
    None
}

/// Every input a decision reads, its own and those of the decisions it requires, in this file
/// and in those it imports: each as the way to give it, the names of the imports that lead to
/// its file and then its name (`["b", "Its Input"]` is given as `{ "b": { "Its Input": 1 } }`).
fn reads(linked: &Json, model: &Json, decision: &Json, seen: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    let key = format!("{}#{}", namespace_of(model), decision["id"].as_str().unwrap_or_default());
    if seen.contains(&key) {
        return;
    }
    seen.push(key);
    let file_of = |reference: &str| -> Option<(&Json, String)> {
        let (namespace, id) = parts(reference);
        if namespace.is_empty() || namespace == namespace_of(model) {
            return Some((model, id.to_string()));
        }
        let other = if namespace == namespace_of(linked) { linked } else { linked["imported"].get(namespace)? };
        Some((other, id.to_string()))
    };
    let list = |part: &str| -> Vec<String> {
        decision["requires"][part]
            .as_array()
            .map(|l| l.iter().filter_map(Json::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    };
    let find =
        |file: &Json, key: &str, id: &str| -> Option<Json> { file.get(key)?.as_array()?.iter().find(|x| x["id"] == id).cloned() };
    for reference in list("inputs") {
        let Some((file, id)) = file_of(&reference) else { continue };
        let Some(input) = find(file, "inputs", &id) else { continue };
        let mut way = import_path(linked, namespace_of(file)).unwrap_or_default();
        way.push(input["name"].as_str().unwrap_or_default().to_string());
        if !out.contains(&way) {
            out.push(way);
        }
    }
    for reference in list("decisions") {
        let Some((file, id)) = file_of(&reference) else { continue };
        if let Some(required) = find(file, "decisions", &id) {
            reads(linked, file, &required, seen, out);
        }
    }
}

/// The decisions of a linked model as a caller sees them: id, name, how each decides, the
/// names of the input data and of the decisions it requires, and every input that has to be
/// given for it (`reads`, see above). What comes from an imported file is named as the
/// decision reads it: `b.Name`.
pub fn listing(linked: &Json) -> Json {
    let list = |model: &Json, key: &str| model.get(key).and_then(Json::as_array).cloned().unwrap_or_default();
    let named = |reference: &str, key: &str| -> String {
        let (namespace, id) = parts(reference);
        let name_in =
            |model: &Json| list(model, key).iter().find(|x| x["id"] == id).and_then(|x| x["name"].as_str().map(str::to_string));
        if namespace.is_empty() {
            return name_in(linked).unwrap_or_else(|| id.to_string());
        }
        let alias = imports_of(linked).into_iter().find(|(_, n)| n == namespace).map(|(name, _)| name).unwrap_or_default();
        let name = linked["imported"].get(namespace).and_then(name_in).unwrap_or_else(|| id.to_string());
        if alias.is_empty() { name } else { format!("{alias}.{name}") }
    };
    Json::Array(
        list(linked, "decisions")
            .iter()
            .map(|d| {
                let needs = |part: &str, key: &str| -> Vec<String> {
                    d["requires"][part]
                        .as_array()
                        .map(|l| l.iter().filter_map(Json::as_str).map(|r| named(r, key)).collect())
                        .unwrap_or_default()
                };
                let mut given = Vec::new();
                reads(linked, linked, d, &mut Vec::new(), &mut given);
                json!({
                    "id": d["id"],
                    "name": d["name"],
                    "kind": d["logic"]["kind"],
                    "inputs": needs("inputs", "inputs"),
                    "requires": needs("decisions", "decisions"),
                    "reads": given,
                })
            })
            .collect(),
    )
}

// ----------------------------------------------------------------- evaluating

/// The files of one evaluation: the model that was asked and what it imports, by namespace.
#[derive(Default)]
struct World {
    engines: RefCell<HashMap<String, Rc<Engine>>>,
}

/// One file while its decisions are worked out.
struct Engine {
    model: Model,
    /// How deep decisions and functions call each other, over all files.
    depth: Rc<Cell<usize>>,
    world: std::rc::Weak<World>,
    /// The variables this file's input data and decisions read: those of the caller for the
    /// file that was asked, and for an imported file what the caller gave under its import name.
    base: RefCell<Scope>,
    /// The names of the imports that lead from the file that was asked to this one. Under
    /// them the caller gives what this file reads. Empty for the file that was asked, and for
    /// one that is reached by imports without a name: it reads the caller's own variables.
    path: Vec<String>,
}

type Cache = Rc<RefCell<HashMap<String, Value>>>;

/// What other files give a decision, to be put in its scope under the names of their imports:
/// the import's name, the name of the thing, the thing.
type Foreign = Vec<(String, String, Value)>;

/// Whether a text uses a name that starts with that prefix: the prefix at the start of a name,
/// not in the middle of one (`data.x` does not mention `a.`).
fn mentions(text: &str, prefix: &str) -> bool {
    text.match_indices(prefix).any(|(at, _)| !text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_'))
}

/// A scope with what came from imported files: under the import's name as a context, or
/// directly for an import without a name.
fn with_foreign(mut scope: Scope, foreign: Foreign) -> Scope {
    let mut grouped: Vec<(String, Vec<(String, Value)>)> = Vec::new();
    for (alias, name, value) in foreign {
        if alias.is_empty() {
            scope = scope.with(&name, value);
            continue;
        }
        match grouped.iter_mut().find(|(a, _)| *a == alias) {
            Some((_, entries)) => entries.push((name, value)),
            None => grouped.push((alias, vec![(name, value)])),
        }
    }
    for (alias, new) in grouped {
        let mut entries = match scope.get(&alias) {
            Some(Value::Ctx(entries)) => entries.clone(),
            _ => Vec::new(),
        };
        for (name, value) in new {
            match entries.iter_mut().find(|(k, _)| *k == name) {
                Some(entry) => entry.1 = value,
                None => entries.push((name, value)),
            }
        }
        scope = scope.with(&alias, Value::Ctx(entries));
    }
    scope
}

fn was_set(before: &Value, after: &Value) -> bool {
    before.is_null() || !after.is_null()
}

impl Engine {
    fn file(&self, namespace: &str) -> Option<Rc<Engine>> {
        self.world.upgrade()?.engines.borrow().get(namespace).cloned()
    }

    fn me(&self) -> Option<Rc<Engine>> {
        self.file(&self.model.namespace)
    }

    /// The file that is imported here under that name.
    fn imported_as(&self, alias: &str) -> Option<Rc<Engine>> {
        self.model.imports.iter().filter(|i| i.name == alias).find_map(|i| self.file(&i.namespace))
    }

    /// Where a kept reference points: the file, the id there, and for another file the name it
    /// is imported under.
    fn target(&self, reference: &str, owner: &str) -> Result<(Rc<Engine>, String, Option<String>), String> {
        let (namespace, id) = parts(reference);
        if namespace.is_empty() || namespace == self.model.namespace {
            let me = self.me().ok_or("the file is no longer there")?;
            return Ok((me, id.to_string(), None));
        }
        let alias = self.model.imports.iter().find(|i| i.namespace == namespace).map(|i| i.name.clone()).unwrap_or_default();
        match self.file(namespace) {
            Some(other) => Ok((other, id.to_string(), Some(alias))),
            None => Err(format!(
                "'{owner}' needs the DMN file with the namespace '{namespace}'{}, which is not stored; import it (decision_import) and try again",
                if alias.is_empty() { String::new() } else { format!(" (imported as '{alias}')") }
            )),
        }
    }

    /// An import whose file is not there and which the logic or the type of something mentions.
    fn lacks(&self, kind: &str, logic: &Option<Logic>, owner: &str) -> Result<(), String> {
        let missing: Vec<&Import> = self.model.imports.iter().filter(|i| self.file(&i.namespace).is_none()).collect();
        if missing.is_empty() {
            return Ok(());
        }
        let text = serde_json::to_string(logic).unwrap_or_default();
        for import in missing {
            // Without a name, what the import brings cannot be told from the text: the
            // requirements that point into the file say it (see `target`).
            if import.name.is_empty() {
                continue;
            }
            let prefix = format!("{}.", import.name);
            if kind.starts_with(&prefix) || mentions(&text, &prefix) {
                return Err(format!(
                    "'{owner}' needs the DMN file with the namespace '{}'{}, which is not stored; import it (decision_import) and try again",
                    import.namespace,
                    if import.name.is_empty() { String::new() } else { format!(" (imported as '{}')", import.name) }
                ));
            }
        }
        Ok(())
    }

    /// The type of that name: one of this file, or `b.tType` of the file imported as `b`, or a
    /// type of a file imported without a name. Gives the file that defines it and its place there.
    fn find_type(&self, name: &str) -> Option<(Rc<Engine>, usize)> {
        if let Some(at) = self.model.types.iter().position(|t| t.name == name) {
            return Some((self.me()?, at));
        }
        for (at, _) in name.match_indices('.') {
            if let Some(found) = self.imported_as(&name[..at]).and_then(|other| other.find_type(&name[at + 1..])) {
                return Some(found);
            }
        }
        for import in self.model.imports.iter().filter(|i| i.name.is_empty()) {
            if let Some(other) = self.file(&import.namespace)
                && let Some(at) = other.model.types.iter().position(|t| t.name == name)
            {
                return Some((other, at));
            }
        }
        let bare = name.rsplit_once(['.', ':']).map(|(_, n)| n)?;
        Some((self.me()?, self.model.types.iter().position(|t| t.name == bare)?))
    }

    /// Runs `work` with `instance of` and the parameters of functions knowing this file's types.
    fn typed<T>(self: &Rc<Self>, work: impl FnOnce() -> T) -> T {
        let types = self.clone();
        feel::with_types(Rc::new(move |v, kind| types.instance_of(v, kind, 0)), work)
    }

    /// Makes a value fit a type, as DMN does where a value is handed over: a list of one is
    /// that one, a single value is a list of one where a list is wanted. What does not fit is
    /// null. `from_outside`: the value comes as JSON, where a date is text: it is read as a date.
    fn coerce(&self, v: Value, kind: &str, from_outside: bool) -> Value {
        let kind = kind.trim();
        if kind.is_empty() || v.is_null() {
            return v;
        }
        match feel::type_by_name(kind) {
            Type::Any => v,
            Type::Named(name) => match self.find_type(&name) {
                Some((file, at)) => file.coerce_item(v, &file.model.types[at], from_outside, 0),
                None => v,
            },
            builtin => self.coerce_builtin(v, &builtin, from_outside),
        }
    }

    fn coerce_builtin(&self, v: Value, kind: &Type, from_outside: bool) -> Value {
        if feel::conforms(&v, kind) == Some(true) {
            return v;
        }
        match (&v, kind) {
            // A list of one stands for that one; a list of one inside it does not.
            (Value::List(items), _) if items.len() == 1 && !matches!(items[0], Value::List(_)) => {
                self.coerce_builtin(items[0].clone(), kind, from_outside)
            }
            (Value::Date(_), Type::DateTime) => {
                let midnight = feel::apply(&Func::Builtin("time"), &[Value::Str("00:00:00Z".into())]);
                feel::apply(&Func::Builtin("date and time"), &[v, midnight])
            }
            (Value::Str(_), Type::Date) if from_outside => feel::apply(&Func::Builtin("date"), &[v]),
            (Value::Str(_), Type::Time) if from_outside => feel::apply(&Func::Builtin("time"), &[v]),
            (Value::Str(_), Type::DateTime) if from_outside => feel::apply(&Func::Builtin("date and time"), &[v]),
            (Value::Str(_), Type::Days | Type::Months) if from_outside => {
                let duration = feel::apply(&Func::Builtin("duration"), &[v]);
                if feel::conforms(&duration, kind) == Some(true) { duration } else { Value::Null }
            }
            _ => Value::Null,
        }
    }

    fn coerce_item(&self, v: Value, item: &ItemType, from_outside: bool, depth: usize) -> Value {
        if v.is_null() || depth > 20 {
            return v;
        }
        if item.collection {
            let items = match v {
                Value::List(items) => items,
                single => vec![single],
            };
            let mut out = Vec::with_capacity(items.len());
            for element in items {
                let fitted = self.coerce_element(element.clone(), item, from_outside, depth);
                if !was_set(&element, &fitted) {
                    return Value::Null;
                }
                out.push(fitted);
            }
            return Value::List(out);
        }
        self.coerce_element(v, item, from_outside, depth)
    }

    /// One value against a type, leaving aside whether the type is a list of such values.
    fn coerce_element(&self, v: Value, item: &ItemType, from_outside: bool, depth: usize) -> Value {
        if item.function {
            return if matches!(v, Value::Func(_)) { v } else { Value::Null };
        }
        if !item.components.is_empty() {
            let v = match v {
                Value::List(mut items) if items.len() == 1 => items.remove(0),
                other => other,
            };
            let Value::Ctx(entries) = v else { return Value::Null };
            // What a decision makes has every part its type names; what comes from outside may lack some.
            if !from_outside && item.components.iter().any(|c| !entries.iter().any(|(k, _)| *k == c.name)) {
                return Value::Null;
            }
            let mut out = Vec::with_capacity(entries.len());
            for (key, value) in entries {
                match item.components.iter().find(|c| c.name == key) {
                    Some(component) => {
                        let fitted = self.coerce_item(value.clone(), component, from_outside, depth + 1);
                        if !was_set(&value, &fitted) {
                            return Value::Null;
                        }
                        out.push((key, fitted));
                    }
                    None => out.push((key, value)),
                }
            }
            return Value::Ctx(out);
        }
        let fitted = if item.base.is_empty() {
            v
        } else {
            match feel::type_by_name(&item.base) {
                Type::Any => v,
                Type::Named(name) => match self.find_type(&name) {
                    Some((file, at)) if file.model.types[at].name != item.name => {
                        file.coerce_item(v, &file.model.types[at], from_outside, depth + 1)
                    }
                    _ => v,
                },
                builtin => self.coerce_builtin(v, &builtin, from_outside),
            }
        };
        if fitted.is_null() || item.allowed.trim().is_empty() {
            return fitted;
        }
        match feel::unary_tests_in(&item.allowed, &fitted, &Scope::new()) {
            Ok(Some(true)) => fitted,
            _ => Value::Null,
        }
    }

    /// Whether a value is of a type of this file, as `instance of` asks: by its kind and its
    /// parts, not by which values are allowed.
    fn instance_of(&self, v: &Value, kind: &str, depth: usize) -> Option<bool> {
        let (file, at) = self.find_type(kind)?;
        let item = &file.model.types[at];
        if depth > 20 {
            return None;
        }
        if v.is_null() {
            return Some(false);
        }
        if item.collection {
            let Value::List(items) = v else { return Some(false) };
            for element in items {
                if !file.element_of(element, item, depth)? {
                    return Some(false);
                }
            }
            return Some(true);
        }
        file.element_of(v, item, depth)
    }

    fn element_of(&self, v: &Value, item: &ItemType, depth: usize) -> Option<bool> {
        if item.function {
            return Some(matches!(v, Value::Func(_)));
        }
        if !item.components.is_empty() {
            let Value::Ctx(entries) = v else { return Some(false) };
            for component in &item.components {
                match entries.iter().find(|(k, _)| *k == component.name) {
                    Some((_, part)) if part.is_null() => {}
                    Some((_, part)) => {
                        let fits = if component.collection || !component.components.is_empty() {
                            let Value::List(items) = part else {
                                if component.collection {
                                    return Some(false);
                                }
                                if !self.element_of(part, component, depth + 1)? {
                                    return Some(false);
                                }
                                continue;
                            };
                            if component.collection {
                                let mut all = true;
                                for element in items {
                                    all &= self.element_of(element, component, depth + 1)?;
                                }
                                all
                            } else {
                                false
                            }
                        } else {
                            self.element_of(part, component, depth + 1)?
                        };
                        if !fits {
                            return Some(false);
                        }
                    }
                    None => return Some(false),
                }
            }
            return Some(true);
        }
        if item.base.is_empty() {
            return Some(true);
        }
        match feel::type_by_name(&item.base) {
            Type::Named(name) if name != item.name => self.instance_of(v, &name, depth + 1),
            Type::Named(_) => None,
            builtin => feel::conforms(v, &builtin),
        }
    }

    /// The type of what a function of the given type gives, if the type says.
    fn output_of(&self, kind: &str) -> String {
        match self.find_type(kind) {
            Some((file, at)) if file.model.types[at].function => file.model.types[at].output.clone(),
            _ => String::new(),
        }
    }

    /// An argument made to fit its parameter. `None` when it is of another kind.
    fn argument(&self, arg: &Value, kind: &str) -> Option<Value> {
        let fitted = self.coerce(arg.clone(), kind, false);
        was_set(arg, &fitted).then_some(fitted)
    }

    fn deeper<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let depth = self.depth.get();
        if depth >= MAX_DEPTH || (depth > 0 && feel::too_deep(false)) {
            return Err("the decisions call each other without end".into());
        }
        if depth == 0 {
            feel::too_deep(true);
        }
        self.depth.set(depth + 1);
        let out = work();
        self.depth.set(depth);
        out
    }

    /// The functions a decision or a business knowledge model may call: the business knowledge
    /// models and decision services it requires.
    fn with_knowledge(
        self: &Rc<Self>,
        mut scope: Scope,
        requires: &Requires,
        base: &Scope,
        owner: &str,
    ) -> Result<Scope, String> {
        let mut foreign = Foreign::new();
        for reference in &requires.knowledge {
            let (file, id, alias) = self.target(reference, owner)?;
            let function = if let Some(k) = file.model.knowledge.iter().find(|k| k.id == id) {
                (k.name.clone(), file.knowledge_function(k))
            } else if let Some(s) = file.model.services.iter().find(|s| s.id == id) {
                let inside = if alias.is_some() { file.base.borrow().clone() } else { base.clone() };
                (s.name.clone(), file.service_function(s, &inside))
            } else {
                continue;
            };
            match alias {
                Some(alias) => foreign.push((alias, function.0, function.1)),
                None => scope = scope.with(&function.0, function.1),
            }
        }
        Ok(with_foreign(scope, foreign))
    }

    fn knowledge_function(self: &Rc<Self>, k: &Knowledge) -> Value {
        let (engine, id) = (self.clone(), k.id.clone());
        let params: Vec<String> = k.params.iter().map(|p| p.name.clone()).collect();
        let call = move |args: &[Value]| -> Value {
            let Some(k) = engine.model.knowledge.iter().find(|k| k.id == id) else { return Value::Null };
            // A business knowledge model sees its arguments, what it requires, and itself.
            let scope = Scope::new().with(&k.name, engine.knowledge_function(k));
            let Ok(mut scope) = engine.with_knowledge(scope, &k.requires, &Scope::new(), &k.name) else { return Value::Null };
            for (param, arg) in k.params.iter().zip(args) {
                let Some(fitted) = engine.argument(arg, &param.kind) else { return Value::Null };
                scope = scope.with(&param.name, fitted);
            }
            let result = match &k.logic {
                // A function in Java: its logic names the method, which is called with the arguments.
                Some(logic) if k.external => {
                    let names = k.params.iter().map(|p| p.name.clone()).collect();
                    match engine.logic(logic, &Scope::new()).map(|spec| feel::external_function(&spec, names)) {
                        Ok(Value::Func(function)) => feel::apply(&function, args),
                        _ => Value::Null,
                    }
                }
                Some(logic) if engine.lacks(&k.kind, &k.logic, &k.name).is_ok() => {
                    engine.deeper(|| engine.logic(logic, &scope)).unwrap_or(Value::Null)
                }
                _ => Value::Null,
            };
            engine.coerce(result, &engine.output_of(&k.kind), false)
        };
        Value::Func(Rc::new(Func::Native { params, call: Rc::new(call) }))
    }

    /// A decision service as a function of its input data and its input decisions.
    fn service_function(self: &Rc<Self>, s: &Service, base: &Scope) -> Value {
        let (engine, id, base) = (self.clone(), s.id.clone(), base.clone());
        let names = self.service_params(s);
        let params: Vec<String> = names.iter().map(|(name, _, _)| name.clone()).collect();
        let call = move |args: &[Value]| -> Value {
            let Some(s) = engine.model.services.iter().find(|s| s.id == id) else { return Value::Null };
            let mut scope = base.clone();
            let cache: Cache = Rc::new(RefCell::new(HashMap::new()));
            for ((name, decision_id, kind), arg) in engine.service_params(s).iter().zip(args) {
                let Some(fitted) = engine.argument(arg, kind) else { return Value::Null };
                scope = scope.with(name, fitted.clone());
                if let Some(decision_id) = decision_id {
                    cache.borrow_mut().insert(format!("{}#{decision_id}", engine.model.namespace), fitted);
                }
            }
            let result = engine.deeper(|| engine.service(s, &scope, &cache)).unwrap_or(Value::Null);
            engine.coerce(result, &engine.output_of(&s.kind), false)
        };
        Value::Func(Rc::new(Func::Native { params, call: Rc::new(call) }))
    }

    /// The parameters of a decision service, input data first, then input decisions: name, the
    /// decision it stands in for, and its type.
    fn service_params(&self, s: &Service) -> Vec<(String, Option<String>, String)> {
        let mut out = Vec::new();
        for id in &s.input_data {
            if let Some(i) = self.model.inputs.iter().find(|i| i.id == *id) {
                out.push((i.name.clone(), None, i.kind.clone()));
            }
        }
        for id in &s.input_decisions {
            if let Some(d) = self.model.decisions.iter().find(|d| d.id == *id) {
                out.push((d.name.clone(), Some(d.id.clone()), d.kind.clone()));
            }
        }
        out
    }

    fn service(self: &Rc<Self>, s: &Service, scope: &Scope, cache: &Cache) -> Result<Value, String> {
        let mut results = Vec::new();
        for reference in &s.outputs {
            let (file, id, alias) = self.target(reference, &s.name)?;
            let Some(d) = file.model.decisions.iter().find(|d| d.id == id) else { continue };
            let inside = if alias.is_some() { file.base.borrow().clone() } else { scope.clone() };
            results.push((d.name.clone(), file.decision(d, &inside, cache)?));
        }
        Ok(if results.len() == 1 { results.remove(0).1 } else { Value::Ctx(results) })
    }

    fn decision(self: &Rc<Self>, d: &Decision, base: &Scope, cache: &Cache) -> Result<Value, String> {
        // Two files may give two decisions the same id.
        let key = format!("{}#{}", self.model.namespace, d.id);
        if let Some(known) = cache.borrow().get(&key) {
            return Ok(known.clone());
        }
        let value = self.deeper(|| {
            // A value that the caller gave, under the name of the import, for a decision of an
            // imported file stands for that decision: `{ "b": { "Its Decision": 5 } }`.
            if !self.path.is_empty()
                && let Some(given) = base.get(&d.name)
            {
                return Ok(self.coerce(given.clone(), &d.kind, true));
            }
            self.lacks(&d.kind, &d.logic, &d.name)?;
            let mut scope = base.clone();
            let mut foreign = Foreign::new();
            for reference in &d.requires.decisions {
                let (file, id, alias) = self.target(reference, &d.name)?;
                let Some(required) = file.model.decisions.iter().find(|r| r.id == id) else { continue };
                match alias {
                    Some(alias) => {
                        let inside = file.base.borrow().clone();
                        let value = file.decision(required, &inside, cache)?;
                        foreign.push((alias, required.name.clone(), value));
                    }
                    None => {
                        let value = self.decision(required, base, cache)?;
                        if !required.variable.is_empty() {
                            scope = scope.with(&required.variable, value.clone());
                        }
                        scope = scope.with(&required.name, value);
                    }
                }
            }
            // The input data of another file is read from what the caller gave for that file.
            for reference in &d.requires.inputs {
                let (file, id, alias) = self.target(reference, &d.name)?;
                if let (Some(alias), Some(input)) = (alias, file.model.inputs.iter().find(|i| i.id == id)) {
                    let value = file.base.borrow().get(&input.name).cloned().unwrap_or(Value::Null);
                    foreign.push((alias, input.name.clone(), value));
                }
            }
            scope = with_foreign(scope, foreign);
            scope = self.with_knowledge(scope, &d.requires, base, &d.name)?;
            let value = match &d.logic {
                Some(logic) => self.logic(logic, &scope).map_err(|p| format!("the decision '{}': {p}", d.name))?,
                // A decision without logic is made outside: its value is given like an input.
                None => base.get(&d.name).cloned().unwrap_or(Value::Null),
            };
            Ok(self.coerce(value, &d.kind, false))
        })?;
        cache.borrow_mut().insert(key, value.clone());
        Ok(value)
    }

    fn function(self: &Rc<Self>, params: &[Param], body: &Logic, scope: &Scope) -> Value {
        let (engine, body, scope, kinds) = (self.clone(), body.clone(), scope.clone(), params.to_vec());
        let call = move |args: &[Value]| -> Value {
            let mut scope = scope.clone();
            for (param, arg) in kinds.iter().zip(args) {
                let Some(fitted) = engine.argument(arg, &param.kind) else { return Value::Null };
                scope = scope.with(&param.name, fitted);
            }
            engine.deeper(|| engine.logic(&body, &scope)).unwrap_or(Value::Null)
        };
        Value::Func(Rc::new(Func::Native { params: params.iter().map(|p| p.name.clone()).collect(), call: Rc::new(call) }))
    }

    fn items(v: Value) -> Option<Vec<Value>> {
        match v {
            Value::Null => None,
            Value::List(items) => Some(items),
            single => Some(vec![single]),
        }
    }

    fn logic(self: &Rc<Self>, logic: &Logic, scope: &Scope) -> Result<Value, String> {
        Ok(match logic {
            Logic::Literal { text, kind } => {
                if text.trim().is_empty() {
                    return Ok(Value::Null);
                }
                let value = self.typed(|| feel::evaluate_in(text, scope)).map_err(|p| format!("'{text}': {p}"))?;
                self.coerce(value, kind, false)
            }
            Logic::Table { table } => self.typed(|| crate::decision::evaluate_feel(table, scope))?,
            Logic::Context { entries } => {
                let mut scope = scope.clone();
                let mut out = Vec::new();
                for entry in entries {
                    let value = self.logic(&entry.value, &scope)?;
                    let value = self.coerce(value, &entry.kind, false);
                    match &entry.name {
                        Some(name) => {
                            scope = scope.with(name, value.clone());
                            out.push((name.clone(), value));
                        }
                        None => return Ok(value),
                    }
                }
                Value::Ctx(out)
            }
            Logic::Invocation { call, bindings } => {
                let Value::Func(function) = self.logic(call, scope)? else { return Ok(Value::Null) };
                let mut given = Vec::new();
                for binding in bindings {
                    given.push((binding.name.clone(), self.logic(&binding.value, scope)?));
                }
                let args: Vec<Value> = match &*function {
                    Func::User { params, .. } | Func::Native { params, .. } => {
                        if given.iter().any(|(name, _)| !params.contains(name)) {
                            return Ok(Value::Null);
                        }
                        params
                            .iter()
                            .map(|p| given.iter().find(|(name, _)| name == p).map(|(_, v)| v.clone()).unwrap_or(Value::Null))
                            .collect()
                    }
                    Func::Builtin(_) => given.into_iter().map(|(_, v)| v).collect(),
                };
                feel::apply(&function, &args)
            }
            Logic::List { items } => Value::List(items.iter().map(|i| self.logic(i, scope)).collect::<Result<_, _>>()?),
            Logic::Relation { columns, rows } => {
                let mut out = Vec::new();
                for row in rows {
                    let mut entries = Vec::new();
                    for (column, cell) in columns.iter().zip(row) {
                        entries.push((column.clone(), self.logic(cell, scope)?));
                    }
                    out.push(Value::Ctx(entries));
                }
                Value::List(out)
            }
            Logic::Function { params, body, external } => match body {
                Some(body) if !*external => self.function(params, body, scope),
                Some(body) => feel::external_function(&self.logic(body, scope)?, params.iter().map(|p| p.name.clone()).collect()),
                None => Value::Null,
            },
            Logic::Conditional { condition, then, otherwise } => match self.logic(condition, scope)? {
                Value::Bool(true) => self.logic(then, scope)?,
                Value::Bool(false) | Value::Null => self.logic(otherwise, scope)?,
                _ => Value::Null,
            },
            Logic::Filter { list, matching } => {
                let Some(items) = Self::items(self.logic(list, scope)?) else { return Ok(Value::Null) };
                let mut kept = Vec::new();
                for item in &items {
                    let mut inner = scope.with("item", item.clone());
                    if let Value::Ctx(entries) = item {
                        inner = inner.with_entries(entries);
                    }
                    match self.logic(matching, &inner)? {
                        Value::Bool(true) => kept.push(item.clone()),
                        // A filter that gives a number picks the element at that place.
                        Value::Num(n) => {
                            let picking = Scope::new().with("list", Value::List(items.clone())).with("at", Value::Num(n));
                            return feel::evaluate_in("list[at]", &picking);
                        }
                        Value::Bool(false) | Value::Null => {}
                        _ => return Ok(Value::Null),
                    }
                }
                Value::List(kept)
            }
            Logic::For { variable, list, body } => {
                let Some(items) = Self::items(self.logic(list, scope)?) else { return Ok(Value::Null) };
                let mut out = Vec::new();
                for item in items {
                    let inner = scope.with(variable, item).with("partial", Value::List(out.clone()));
                    out.push(self.logic(body, &inner)?);
                }
                Value::List(out)
            }
            Logic::Some { variable, list, body } | Logic::Every { variable, list, body } => {
                let every = matches!(logic, Logic::Every { .. });
                let Some(items) = Self::items(self.logic(list, scope)?) else { return Ok(Value::Null) };
                let (mut unknown, mut decided) = (false, false);
                for item in items {
                    match self.logic(body, &scope.with(variable, item))? {
                        Value::Bool(b) if b != every => decided = true,
                        Value::Bool(_) => {}
                        Value::Null => unknown = true,
                        _ => return Ok(Value::Null),
                    }
                }
                if decided {
                    Value::Bool(!every)
                } else if unknown {
                    Value::Null
                } else {
                    Value::Bool(every)
                }
            }
        })
    }
}

/// Evaluates a decision (by id or name) in a scope, keeping FEEL's own values. The name may also
/// be that of a decision service or of a business knowledge model, which is then called with the
/// values of the scope that have the names of its parameters.
pub fn evaluate_in(model: &Json, decision: &str, scope: &Scope) -> Result<Value, String> {
    let model: Model = serde_json::from_value(model.clone()).map_err(|e| format!("the stored model cannot be read: {e}"))?;
    // The files it imports, as `link` attached them.
    let mut others = Vec::new();
    for (namespace, imported) in &model.imported {
        let other: Model = serde_json::from_value(imported.clone())
            .map_err(|e| format!("the stored model with the namespace '{namespace}' cannot be read: {e}"))?;
        others.push(other);
    }
    let world = Rc::new(World::default());
    let depth = Rc::new(Cell::new(0));
    let own = model.namespace.clone();
    let linked = json!({ "namespace": own, "imports": model.imports, "imported": model.imported });
    for (model, root) in std::iter::once((model, true)).chain(others.into_iter().map(|m| (m, false))) {
        if root || model.namespace != own {
            let path = if root { Vec::new() } else { import_path(&linked, &model.namespace).unwrap_or_default() };
            let engine =
                Engine { model, depth: depth.clone(), world: Rc::downgrade(&world), base: RefCell::new(Scope::new()), path };
            world.engines.borrow_mut().insert(engine.model.namespace.clone(), Rc::new(engine));
        }
    }
    let Some(engine) = world.engines.borrow().get(&own).cloned() else { return Err("the model cannot be read".into()) };
    // What comes in is made to fit the type its input data declares. An imported file reads
    // what was given under the names of the imports that lead to it.
    let files: Vec<Rc<Engine>> = world.engines.borrow().values().cloned().collect();
    for file in files {
        let mut base = {
            let mut at = Some(Value::Ctx(Vec::new()));
            let mut given = scope.clone();
            for name in &file.path {
                at = given.get(name).cloned();
                given = match &at {
                    Some(Value::Ctx(entries)) => Scope::new().with_entries(entries),
                    _ => Scope::new(),
                };
            }
            if at.is_some() { given } else { Scope::new() }
        };
        for input in &file.model.inputs {
            if let Some(value) = base.get(&input.name).cloned()
                && !input.kind.is_empty()
            {
                base = base.with(&input.name, file.coerce(value, &input.kind, true));
            }
        }
        *file.base.borrow_mut() = base;
    }
    let base = engine.base.borrow().clone();
    engine.typed(|| evaluate_with(&engine, decision, &base))
}

fn evaluate_with(engine: &Rc<Engine>, decision: &str, base: &Scope) -> Result<Value, String> {
    let cache: Cache = Rc::new(RefCell::new(HashMap::new()));
    let by = |id: &str, name: &str| id == decision || name == decision;
    if let Some(d) = engine.model.decisions.iter().find(|d| by(&d.id, &d.name)) {
        return engine.decision(d, base, &cache);
    }
    let argument = |name: &str| base.get(name).cloned().unwrap_or(Value::Null);
    if let Some(s) = engine.model.services.iter().find(|s| by(&s.id, &s.name)) {
        let args: Vec<Value> = engine.service_params(s).iter().map(|(name, _, _)| argument(name)).collect();
        let Value::Func(function) = engine.service_function(s, &Scope::new()) else { return Ok(Value::Null) };
        return Ok(feel::apply(&function, &args));
    }
    if let Some(k) = engine.model.knowledge.iter().find(|k| by(&k.id, &k.name)) {
        let args: Vec<Value> = k.params.iter().map(|p| argument(&p.name)).collect();
        let Value::Func(function) = engine.knowledge_function(k) else { return Ok(Value::Null) };
        return Ok(feel::apply(&function, &args));
    }
    // A decision of an imported file: `b.Its Name`.
    for (at, _) in decision.match_indices('.') {
        if let Some(other) = engine.imported_as(&decision[..at]) {
            let inside = other.base.borrow().clone();
            return evaluate_with(&other, &decision[at + 1..], &inside);
        }
    }
    let known: Vec<String> = engine.model.decisions.iter().map(|d| format!("'{}'", d.name)).collect();
    Err(format!(
        "there is no decision '{decision}' in '{}' (it has {})",
        engine.model.name,
        if known.is_empty() { "none".to_string() } else { known.join(", ") }
    ))
}

/// Evaluates a decision (by id or name) for variables. The result is JSON: dates, times and
/// durations as ISO 8601 text.
pub fn evaluate(model: &Json, decision: &str, vars: &Vars) -> Result<Json, String> {
    evaluate_in(model, decision, &Scope::from_vars(vars)).map(|v| v.to_json())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISH: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" id="dinner" name="Dinner" namespace="urn:example">
  <itemDefinition name="tSeason"><typeRef>string</typeRef><allowedValues><text>"Winter", "Summer", "Spring", "Fall"</text></allowedValues></itemDefinition>
  <inputData id="in_season" name="Season"><variable name="Season" typeRef="tSeason"/></inputData>
  <inputData id="in_guests" name="Guest Count"><variable name="Guest Count" typeRef="number"/></inputData>
  <inputData id="in_day" name="Day"><variable name="Day" typeRef="date"/></inputData>
  <decision id="dish" name="Dish">
    <variable name="Dish" typeRef="string"/>
    <informationRequirement><requiredInput href="#in_season"/></informationRequirement>
    <informationRequirement><requiredInput href="#in_guests"/></informationRequirement>
    <decisionTable hitPolicy="UNIQUE">
      <input label="Season"><inputExpression typeRef="string"><text>Season</text></inputExpression></input>
      <input label="How many guests"><inputExpression typeRef="number"><text>Guest Count</text></inputExpression></input>
      <output name="dish" typeRef="string"/>
      <rule><inputEntry><text>"Fall"</text></inputEntry><inputEntry><text>&lt;= 8</text></inputEntry><outputEntry><text>"Spareribs"</text></outputEntry></rule>
      <rule><inputEntry><text>"Winter"</text></inputEntry><inputEntry><text>&lt;= 8</text></inputEntry><outputEntry><text>"Roastbeef"</text></outputEntry></rule>
      <rule><inputEntry><text>"Spring"</text></inputEntry><inputEntry><text>[5..8]</text></inputEntry><outputEntry><text>"Steak"</text></outputEntry></rule>
      <rule><inputEntry><text>"Fall", "Winter", "Spring"</text></inputEntry><inputEntry><text>&gt; 8</text></inputEntry><outputEntry><text>"Stew"</text></outputEntry></rule>
      <rule><inputEntry><text>"Summer"</text></inputEntry><inputEntry><text></text></inputEntry><outputEntry><text>"Light Salad and a nice Steak"</text></outputEntry></rule>
    </decisionTable>
  </decision>
  <businessKnowledgeModel id="bkm_per_guest" name="per guest">
    <encapsulatedLogic><formalParameter name="amount" typeRef="number"/><formalParameter name="guests" typeRef="number"/>
      <literalExpression><text>decimal(amount / guests, 2)</text></literalExpression></encapsulatedLogic>
  </businessKnowledgeModel>
  <decision id="beverages" name="Beverages">
    <informationRequirement><requiredDecision href="#dish"/></informationRequirement>
    <informationRequirement><requiredInput href="#in_guests"/></informationRequirement>
    <decisionTable hitPolicy="COLLECT">
      <input><inputExpression><text>Dish</text></inputExpression></input>
      <input><inputExpression><text>Guest Count</text></inputExpression></input>
      <output name="beverages"/>
      <rule><inputEntry><text>"Spareribs"</text></inputEntry><inputEntry><text>-</text></inputEntry><outputEntry><text>"Aecht Schlenkerla Rauchbier"</text></outputEntry></rule>
      <rule><inputEntry><text>"Stew"</text></inputEntry><inputEntry><text>-</text></inputEntry><outputEntry><text>"Guiness"</text></outputEntry></rule>
      <rule><inputEntry><text>-</text></inputEntry><inputEntry><text>&gt; 2</text></inputEntry><outputEntry><text>"Water"</text></outputEntry></rule>
    </decisionTable>
  </decision>
  <decision id="plan" name="Plan">
    <informationRequirement><requiredDecision href="#dish"/></informationRequirement>
    <informationRequirement><requiredDecision href="#beverages"/></informationRequirement>
    <informationRequirement><requiredInput href="#in_day"/></informationRequirement>
    <knowledgeRequirement><requiredKnowledge href="#bkm_per_guest"/></knowledgeRequirement>
    <context>
      <contextEntry><variable name="dish"/><literalExpression><text>Dish</text></literalExpression></contextEntry>
      <contextEntry><variable name="drinks"/><literalExpression><text>count(Beverages)</text></literalExpression></contextEntry>
      <contextEntry><variable name="shop on"/><literalExpression><text>Day - duration("P2D")</text></literalExpression></contextEntry>
      <contextEntry><variable name="cost each"/>
        <invocation><literalExpression><text>per guest</text></literalExpression>
          <binding><parameter name="amount"/><literalExpression><text>100</text></literalExpression></binding>
          <binding><parameter name="guests"/><literalExpression><text>Guest Count</text></literalExpression></binding>
        </invocation></contextEntry>
    </context>
  </decision>
</definitions>"##;

    fn vars(v: Json) -> Vars {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn reads_and_evaluates_a_decision_table() {
        let (model, warnings) = import(DISH).unwrap();
        assert_eq!(warnings, Vec::<String>::new());
        assert_eq!(
            decisions(&model),
            vec![("dish".into(), "Dish".into()), ("beverages".into(), "Beverages".into()), ("plan".into(), "Plan".into())]
        );
        let dish =
            |season: &str, guests: i64| evaluate(&model, "Dish", &vars(json!({ "Season": season, "Guest Count": guests })));
        assert_eq!(dish("Fall", 4), Ok(json!("Spareribs")));
        assert_eq!(dish("Winter", 8), Ok(json!("Roastbeef")));
        assert_eq!(dish("Spring", 6), Ok(json!("Steak")));
        assert_eq!(dish("Spring", 4), Ok(Json::Null), "no rule matches");
        assert_eq!(dish("Winter", 12), Ok(json!("Stew")));
        assert_eq!(dish("Summer", 99), Ok(json!("Light Salad and a nice Steak")));
        assert_eq!(dish("Monsoon", 4), Ok(Json::Null), "a season that is not allowed is null");
        assert_eq!(evaluate(&model, "dish", &vars(json!({ "Season": "Fall", "Guest Count": 4 }))), Ok(json!("Spareribs")));
        assert!(evaluate(&model, "Dessert", &Map::new()).unwrap_err().contains("there is no decision 'Dessert'"));
    }

    #[test]
    fn required_decisions_knowledge_and_dates() {
        let (model, _) = import(DISH).unwrap();
        let v = vars(json!({ "Season": "Fall", "Guest Count": 3, "Day": "2026-12-24" }));
        assert_eq!(evaluate(&model, "Beverages", &v), Ok(json!(["Aecht Schlenkerla Rauchbier", "Water"])));
        assert_eq!(
            evaluate(&model, "Plan", &v),
            Ok(json!({ "dish": "Spareribs", "drinks": 2, "shop on": "2026-12-22", "cost each": 33.33 }))
        );
        // The model is plain JSON: it survives being stored and read back.
        let stored: Json = serde_json::from_str(&serde_json::to_string(&model).unwrap()).unwrap();
        assert_eq!(evaluate(&stored, "Plan", &v).unwrap()["dish"], "Spareribs");
    }

    #[test]
    fn says_what_is_not_followed() {
        assert!(import("<definitions").unwrap_err().contains("not well-formed"));
        assert!(import("<bpmn/>").unwrap_err().contains("not a DMN file"));
        let (model, warnings) = import(
            r#"<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" name="x">
                 <import name="other" namespace="urn:other" importType="https://www.omg.org/spec/DMN/20191111/MODEL/"/>
                 <import name="scores" namespace="urn:pmml" importType="http://www.dmg.org/PMML-4_3"/>
                 <decision id="d" name="D"/>
                 <businessKnowledgeModel id="b" name="B"><encapsulatedLogic kind="Java"><context/></encapsulatedLogic></businessKnowledgeModel>
               </definitions>"#,
        )
        .unwrap();
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(
            warnings[0].contains("imports 'scores' of the kind http://www.dmg.org/PMML-4_3") && warnings[1].contains("no logic")
        );
        assert!(warnings[2].contains("Java"), "{warnings:?}");
        // The import of a DMN file is kept, to be followed when a decision is asked.
        assert_eq!(model["imports"], json!([{ "name": "other", "namespace": "urn:other" }]));
    }

    /// A model in the namespace `urn:<name>` with the given content.
    fn file(name: &str, content: &str) -> Json {
        let xml = format!(
            r#"<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" id="same" name="{name}" namespace="urn:{name}">{content}</definitions>"#
        );
        import(&xml).unwrap().0
    }

    fn literal(id: &str, name: &str, requires: &str, text: &str) -> String {
        format!(
            r#"<decision id="{id}" name="{name}"><variable name="{name}"/>{requires}<literalExpression><text>{text}</text></literalExpression></decision>"#
        )
    }

    #[test]
    fn imports_are_followed_by_namespace() {
        // c defines an input, a type and a decision; b imports c and adds to it; a imports b
        // under a name and c without one. Every file has the same id and the same decision id.
        let c = file(
            "c",
            &(r#"<itemDefinition name="tSmall"><typeRef>number</typeRef><allowedValues><text>&lt; 10</text></allowedValues></itemDefinition>
               <inputData id="n" name="N"><variable name="N" typeRef="tSmall"/></inputData>"#
                .to_string()
                + &literal("d", "Twice", r##"<informationRequirement><requiredInput href="#n"/></informationRequirement>"##, "N * 2")),
        );
        let b = file(
            "b",
            &(r#"<import name="c" namespace="urn:c"/>"#.to_string()
                + &literal(
                    "d",
                    "More",
                    r#"<informationRequirement><requiredDecision href="urn:c#d"/></informationRequirement>"#,
                    "c.Twice + 1",
                )),
        );
        let a = file(
            "a",
            &(r#"<import name="b" namespace="urn:b"/><import name="" namespace="urn:c"/>"#.to_string()
                + &literal(
                    "d",
                    "All",
                    r#"<informationRequirement><requiredDecision href="urn:b#d"/></informationRequirement>
                       <informationRequirement><requiredDecision href="urn:c#d"/></informationRequirement>
                       <informationRequirement><requiredInput href="urn:c#n"/></informationRequirement>"#,
                    "[b.More, Twice, N, N instance of tSmall]",
                )
                + &literal("e", "Alone", "", "1 + 1")),
        );
        let store = |files: Vec<Json>| move |namespace: &str| files.iter().find(|f| f["namespace"] == namespace).cloned();
        let all = link(&a, &store(vec![b.clone(), c.clone()]));
        assert_eq!(missing_imports(&all), []);
        assert_eq!(import_path(&all, "urn:b"), Some(vec!["b".to_string()]));
        assert_eq!(import_path(&all, "urn:c"), Some(vec![]), "the shortest way to c has no name");
        // c is imported without a name: its input is given as it is; b reads the same c.
        assert_eq!(evaluate(&all, "All", &vars(json!({ "N": 4 }))), Ok(json!([9, 8, 4, true])));
        // What does not fit the type the imported file declares is no value there.
        assert_eq!(evaluate(&all, "All", &vars(json!({ "N": 40 }))), Ok(json!([null, null, null, false])));
        // A decision of an imported file, asked through the file that imports it.
        assert_eq!(evaluate(&all, "b.More", &vars(json!({ "N": 1 }))), Ok(json!(3)));
        assert_eq!(listing(&all)[0]["requires"], json!(["b.More", "Twice"]));
        assert_eq!(listing(&all)[0]["inputs"], json!(["N"]));
        assert_eq!(listing(&all)[0]["reads"], json!([["N"]]));
        let through_b = link(&b, &store(vec![c.clone()]));
        assert_eq!(listing(&through_b)[0]["reads"], json!([["c", "N"]]), "b gives c's input under the import's name");

        // Without c: b cannot answer, and it is said which file is missing; what needs
        // nothing of it is worked out all the same.
        let partly = link(&a, &store(vec![b.clone()]));
        assert_eq!(missing_imports(&partly), [(String::new(), "urn:c".to_string())]);
        let problem = evaluate(&partly, "All", &vars(json!({ "N": 4 }))).unwrap_err();
        assert!(
            problem.contains("needs the DMN file with the namespace 'urn:c'") && problem.contains("is not stored"),
            "{problem}"
        );
        assert_eq!(evaluate(&partly, "Alone", &vars(json!({}))), Ok(json!(2)));
        // Not linked at all is the same as nothing stored.
        assert!(evaluate(&a, "All", &vars(json!({ "N": 4 }))).unwrap_err().contains("'urn:b' (imported as 'b')"));

        // Files that import each other, and a file that imports itself, end.
        let x = file(
            "x",
            &(r#"<import name="y" namespace="urn:y"/><import name="x" namespace="urn:x"/>"#.to_string()
                + &literal("d", "X", "", "1")),
        );
        let y = file(
            "y",
            &(r#"<import name="x" namespace="urn:x"/>"#.to_string()
                + &literal(
                    "d",
                    "Y",
                    r#"<informationRequirement><requiredDecision href="urn:x#d"/></informationRequirement>"#,
                    "x.X + 1",
                )),
        );
        let round = link(&x, &store(vec![x.clone(), y.clone()]));
        assert_eq!(evaluate(&round, "y.Y", &vars(json!({}))), Ok(json!(2)));
        assert_eq!(evaluate(&round, "X", &vars(json!({}))), Ok(json!(1)));
    }
}
