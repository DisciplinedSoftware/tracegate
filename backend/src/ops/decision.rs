//! Decisions from DMN files: imported once, then evaluated by the business-rule tasks that name
//! them (`data.decision_ref`), or tried out directly.

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Ctx, Empty, Op, op};
use crate::db::{new_id, now};
use crate::error::{AppError, Result};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "decision_import",
            "POST",
            "/decisions",
            "Import a DMN file (DMN 1.1 to 1.5 XML in `source`): its decisions become available to business-rule tasks, which name one by id or name in data.decision_ref. Decision tables, literal expressions, contexts, invocations, business knowledge models and required decisions are read; expressions are FEEL. Importing a file with the same definitions id and namespace again replaces the earlier version. A file may import other DMN files (`<import>`): they are found by namespace among the imported files when a decision is made, so the order of importing does not matter; `imports` says for each whether its file is there. `warnings` lists what is kept but not evaluated, and the imports whose file is not there yet.",
            decision_import,
        ),
        op("decision_list", "GET", "/decisions", "List the imported DMN files with the decisions each holds.", decision_list),
        op(
            "decision_get",
            "GET",
            "/decisions/{decision_id}",
            "Get one imported DMN file: its decisions with their inputs and required decisions, the files it imports (`imports`), what was read from it (`model`) and the XML as imported (`source`).",
            decision_get,
        ),
        op(
            "decision_evaluate",
            "POST",
            "/decisions/{decision_id}/evaluate",
            "Evaluate a decision of an imported DMN file with the given variables, without any item: for trying a decision out. `decision` is its id or name (not needed when the file holds one decision). Required decisions are evaluated first, those of imported files too. The input data of a file imported as `b` is given under that name: {\"b\": {\"Its Input\": 1}}. The result has DMN's shape: one output gives the value, several an object, the collect, rule order and output order policies a list.",
            decision_evaluate,
        ),
        op(
            "decision_delete",
            "DELETE",
            "/decisions/{decision_id}",
            "Remove an imported DMN file. Business-rule tasks that name one of its decisions, or a decision of a file that imports it, then stop with a problem until it is imported again.",
            decision_delete,
        ),
    ]
}

struct Stored {
    id: String,
    key: String,
    name: String,
    version: i64,
    source: String,
    model: Value,
    decisions: Value,
    created_at: String,
    updated_at: String,
}

const COLUMNS: &str = "id, key, name, version, source, model, decisions, created_at, updated_at";

fn stored(r: &rusqlite::Row) -> rusqlite::Result<(Stored, String, String)> {
    Ok((
        Stored {
            id: r.get(0)?,
            key: r.get(1)?,
            name: r.get(2)?,
            version: r.get(3)?,
            source: r.get(4)?,
            model: Value::Null,
            decisions: Value::Null,
            created_at: r.get(7)?,
            updated_at: r.get(8)?,
        },
        r.get(5)?,
        r.get(6)?,
    ))
}

fn load(ctx: &Ctx, id: &str) -> Result<Stored> {
    let found = ctx
        .tx
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM decisions WHERE id = ?1 OR key = ?1 ORDER BY (id = ?1) DESC, updated_at DESC LIMIT 1"
            ),
            [id],
            stored,
        )
        .optional()?;
    let (mut s, model, decisions) = found.ok_or_else(|| AppError::not_found("decision file", id))?;
    s.model = serde_json::from_str(&model)?;
    s.decisions = serde_json::from_str(&decisions)?;
    Ok(s)
}

/// What a caller sees of a stored file. `full`: with the model and the XML. The decisions and
/// the imports are told as they are now: with the files it imports that are stored.
fn view(ctx: &Ctx, s: &Stored, full: bool) -> Value {
    let linked = crate::db::linked_decision(ctx.tx, &s.model);
    let mut out = json!({
        "id": s.id,
        "key": s.key,
        "name": s.name,
        "version": s.version,
        "decisions": crate::dmn::listing(&linked),
        "imports": imports(ctx, &linked),
        "created_at": s.created_at,
        "updated_at": s.updated_at,
    });
    if full {
        out["model"] = s.model.clone();
        out["source"] = json!(s.source);
    }
    out
}

/// The files a model imports: the name each is used under, its namespace, and the stored file
/// that has it (`file`: its id and name), or null while it is not imported.
fn imports(ctx: &Ctx, linked: &Value) -> Value {
    let list = linked["imports"].as_array().cloned().unwrap_or_default();
    json!(
        list.iter()
            .map(|import| {
                let file: Option<(String, String)> = ctx
                    .tx
                    .query_row(
                        "SELECT id, name FROM decisions WHERE json_extract(model, '$.namespace') = ?1 ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                        [import["namespace"].as_str().unwrap_or_default()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .ok()
                    .flatten();
                json!({
                    "name": import["name"],
                    "namespace": import["namespace"],
                    "file": file.map(|(id, name)| json!({ "id": id, "name": name })),
                })
            })
            .collect::<Vec<_>>()
    )
}

/// What in the logic of a decision cannot be read as FEEL, so that it is said when the file is
/// imported and not only when an item gets there.
fn unreadable(logic: &Value, whose: &str, out: &mut Vec<String>) {
    match logic {
        Value::Array(list) => list.iter().for_each(|inner| unreadable(inner, whose, out)),
        Value::Object(map) => {
            match map.get("kind").and_then(Value::as_str) {
                Some("literal") => {
                    let text = map.get("text").and_then(Value::as_str).unwrap_or_default();
                    if !text.trim().is_empty()
                        && let Err(problem) = crate::feel::check(text)
                    {
                        out.push(format!("The expression '{text}' of '{whose}' cannot be read: {problem}."));
                    }
                    for (class, method) in crate::feel::external_methods(text) {
                        if !crate::feel::java_emulated(&class, &method) {
                            out.push(format!(
                                "'{whose}' calls the Java method {method} of {class}, which Tracegate does not emulate: it gives null."
                            ));
                        }
                    }
                }
                Some("table") => {
                    if let Some(Err(problem)) = map.get("table").map(crate::decision::check) {
                        out.push(format!("The decision table of '{whose}' cannot be read: {problem}."));
                    }
                }
                _ => {}
            }
            // Whatever else it holds (entries, bindings, a body, ...) is looked into.
            for (key, inner) in map {
                if key != "table" && (inner.is_object() || inner.is_array()) {
                    unreadable(inner, whose, out);
                }
            }
        }
        _ => {}
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ImportInput {
    /// The DMN XML.
    source: String,
    /// A name for the file. Default: the name of its definitions.
    name: Option<String>,
    /// Who imports it, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

fn decision_import(ctx: &Ctx, input: ImportInput) -> Result<Value> {
    let (model, mut warnings) = crate::dmn::import(&input.source)
        .map_err(|problem| AppError::invalid(format!("the DMN file cannot be read: {problem}")))?;
    for part in ["decisions", "knowledge"] {
        for one in model[part].as_array().into_iter().flatten() {
            unreadable(&one["logic"], one["name"].as_str().unwrap_or_default(), &mut warnings);
        }
    }
    // A file without a decision is kept for the files that import it: its input data, its
    // types and its functions.
    let holds = |part: &str| model[part].as_array().is_some_and(|list| !list.is_empty());
    if !["decisions", "knowledge", "services", "inputs", "types", "imports"].into_iter().any(holds) {
        return Err(AppError::invalid("the DMN file holds no decision"));
    }
    let decisions =
        json!(crate::dmn::decisions(&model).into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>());
    let namespace = model["namespace"].as_str().unwrap_or_default().to_string();
    let given = input.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let name = given.or(model["name"].as_str().filter(|n| !n.is_empty())).unwrap_or("Decisions").to_string();
    // The id of the definitions and their namespace say which file this is; one without an id
    // is always a new file. (Two files that import each other may carry the same id.)
    let key = model["id"].as_str().filter(|k| !k.is_empty()).map(str::to_string).unwrap_or_else(|| new_id("dmnkey"));
    let at = now();
    let known: Option<String> = ctx
        .tx
        .query_row(
            "SELECT id FROM decisions WHERE key = ?1 AND coalesce(json_extract(model, '$.namespace'), '') = ?2",
            [&key, &namespace],
            |r| r.get(0),
        )
        .optional()?;
    let id = match known {
        Some(id) => {
            ctx.tx.execute(
                "UPDATE decisions SET name = ?2, version = version + 1, source = ?3, model = ?4, decisions = ?5, updated_at = ?6 WHERE id = ?1",
                params![id, name, input.source, model.to_string(), decisions.to_string(), at],
            )?;
            id
        }
        None => {
            let id = new_id("dmn");
            ctx.tx.execute(
                "INSERT INTO decisions (id, key, name, source, model, decisions, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                params![id, key, name, input.source, model.to_string(), decisions.to_string(), at],
            )?;
            id
        }
    };
    // The files it imports are looked for now, to say which are not there; they are looked
    // for again each time a decision is made.
    let linked = crate::db::linked_decision(ctx.tx, &model);
    for (alias, namespace) in crate::dmn::missing_imports(&linked) {
        warnings.push(format!(
            "The DMN file with the namespace '{namespace}'{} is imported and is not stored: the decisions that need it cannot be made until it is imported (decision_import).",
            if alias.is_empty() { String::new() } else { format!(" (as '{alias}')") }
        ));
    }
    let mut out = view(ctx, &load(ctx, &id)?, false);
    out["warnings"] = json!(warnings);
    Ok(out)
}

fn decision_list(ctx: &Ctx, _: Empty) -> Result<Value> {
    let mut stmt = ctx.tx.prepare(&format!("SELECT {COLUMNS} FROM decisions ORDER BY name COLLATE NOCASE, created_at"))?;
    let rows = stmt.query_map([], stored)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut files = Vec::new();
    for (mut s, model, decisions) in rows {
        s.model = serde_json::from_str(&model)?;
        s.decisions = serde_json::from_str(&decisions)?;
        files.push(view(ctx, &s, false));
    }
    Ok(json!({ "decisions": files }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdInput {
    /// The id of the imported file (`dmn_...`), or the id of its DMN definitions. When two files
    /// with different namespaces carry the same definitions id, that id means the one imported last.
    decision_id: String,
}

fn decision_get(ctx: &Ctx, input: IdInput) -> Result<Value> {
    Ok(view(ctx, &load(ctx, &input.decision_id)?, true))
}

fn decision_delete(ctx: &Ctx, input: IdInput) -> Result<Value> {
    let s = load(ctx, &input.decision_id)?;
    ctx.tx.execute("DELETE FROM decisions WHERE id = ?1", [&s.id])?;
    Ok(json!({ "deleted": s.id, "name": s.name }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EvaluateInput {
    decision_id: String,
    /// The decision to evaluate: its id or name, or `b.Name` for a decision of the file imported
    /// as `b`. Not needed when the file holds one decision.
    decision: Option<String>,
    /// The variables the decision reads.
    #[serde(default)]
    variables: Map<String, Value>,
}

fn decision_evaluate(ctx: &Ctx, input: EvaluateInput) -> Result<Value> {
    let s = load(ctx, &input.decision_id)?;
    let all = crate::dmn::decisions(&s.model);
    let wanted = match input.decision.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(named) => named.to_string(),
        None => match all.as_slice() {
            [(id, _)] => id.clone(),
            _ => {
                let names: Vec<String> = all.iter().map(|(_, name)| format!("'{name}'")).collect();
                return Err(AppError::invalid(format!(
                    "'{}' holds {} decisions; say which with `decision`: {}",
                    s.name,
                    all.len(),
                    names.join(", ")
                )));
            }
        },
    };
    let linked = crate::db::linked_decision(ctx.tx, &s.model);
    let result = crate::dmn::evaluate(&linked, &wanted, &input.variables)
        .map_err(|problem| AppError::invalid(format!("the decision could not be made: {problem}")))?;
    let found = all.iter().find(|(id, name)| *id == wanted || *name == wanted);
    Ok(json!({
        "decision": { "id": found.map(|f| f.0.as_str()).unwrap_or(&wanted), "name": found.map(|f| f.1.as_str()).unwrap_or(&wanted) },
        "result": result,
    }))
}
