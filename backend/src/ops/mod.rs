//! The operation registry: the single list of everything Tracegate can do.
//!
//! Each `Op` is declared once with its HTTP method, path and typed input. The
//! REST router (`http.rs`), the MCP tool list (`mcp.rs`) and the OpenAPI
//! document are all generated from this list, so a capability cannot exist in
//! one surface and be missing from another.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::OnceLock;

use rusqlite::{Transaction, TransactionBehavior};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::db::{App, now};
use crate::error::{AppError, Result};

pub mod attach;
pub mod decision;
pub mod event;
pub mod external;
pub mod item;
pub mod job;
pub mod metrics;
pub mod process;
pub mod project;
pub mod report;
pub mod resources;
pub mod storage;
pub mod structure;

pub struct Ctx<'a> {
    pub tx: &'a Transaction<'a>,
    pub app: &'a App,
    /// Which surface the call came from: `rest`, `mcp` or `cli`.
    pub source: &'static str,
    refs: RefCell<(Option<String>, Option<String>)>,
    /// Blob files written by this call; removed again if the call fails.
    created: RefCell<Vec<PathBuf>>,
    /// Blob files to remove once the call has committed.
    removed: RefCell<Vec<PathBuf>>,
    /// The person whose key was touched for this call, when it needed one (see `person_keys`).
    pub signer: Option<crate::person_keys::Signer>,
}

impl Ctx<'_> {
    /// Records which process and item this call touched, for the audit log.
    pub fn touch(&self, process_id: Option<&str>, item_id: Option<&str>) {
        let mut refs = self.refs.borrow_mut();
        if let Some(p) = process_id {
            refs.0 = Some(p.to_string());
        }
        if let Some(i) = item_id {
            refs.1 = Some(i.to_string());
        }
    }
    pub fn blob_created(&self, path: PathBuf) {
        self.created.borrow_mut().push(path);
    }
    pub fn blob_removed(&self, path: PathBuf) {
        self.removed.borrow_mut().push(path);
    }
}

type Handler = Box<dyn Fn(&Ctx, Value) -> Result<Value> + Send + Sync>;

pub struct Op {
    /// Stable identifier; also the MCP tool name.
    pub name: &'static str,
    pub method: &'static str,
    /// Path under `/api`, with `{param}` placeholders taken from the input.
    pub path: &'static str,
    pub summary: &'static str,
    /// JSON Schema of the input object (path, query and body fields merged).
    pub schema: Value,
    /// Whether calls leave an audit record. Off for the calls workers repeat every few seconds.
    pub audit: bool,
    /// Only for the runtime's own workers, in its process: not a REST route, MCP tool or
    /// OpenAPI operation. Nothing outside the desktop can take or report a job.
    pub internal: bool,
    /// Offered to agents (MCP and the chat's tools). Off for what a person decides alone, such as
    /// making a private project visible to others: such an operation is a REST route of the
    /// desktop's own interface only.
    pub agents: bool,
    /// A report that can be made as of an earlier moment (`as_of`): on the store rebuilt as it
    /// stood then (see [`crate::asof`]).
    pub dated: bool,
    run: Handler,
    /// Work done before the transaction, without holding the store: streaming and hashing files
    /// the input names (see `storage::resolve_locators`). It may complete the input.
    prepare: Option<fn(&App, &mut Value) -> Result<()>>,
    /// For operations that read files at length: run instead of `run`, outside any transaction;
    /// they take the store only for short reads (`App::run` of another operation).
    direct: Option<Handler2>,
}

type Handler2 = Box<dyn Fn(&App, Value) -> Result<Value> + Send + Sync>;

impl Op {
    pub fn mutating(&self) -> bool {
        self.method != "GET"
    }
    /// Keeps this operation out of the audit log.
    pub fn quiet(mut self) -> Op {
        self.audit = false;
        self
    }
    /// Keeps this operation inside the runtime (see [`Op::internal`]).
    /// Only a person, through the desktop's interface: not an MCP or chat tool.
    pub fn person_only(mut self) -> Op {
        self.agents = false;
        self
    }
    /// Makes this report one that can be made as of an earlier moment (see [`Op::dated`]).
    pub fn dated(mut self) -> Op {
        self.dated = true;
        self
    }
    pub fn internal(mut self) -> Op {
        self.internal = true;
        self
    }
    pub fn prepared(mut self, prepare: fn(&App, &mut Value) -> Result<()>) -> Op {
        self.prepare = Some(prepare);
        self
    }
    pub fn path_params(&self) -> Vec<&'static str> {
        self.path.split('/').filter_map(|s| s.strip_prefix('{')?.strip_suffix('}')).collect()
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

/// An operation that reads or writes files at length: it runs outside any transaction (see
/// [`Op::direct`]) and takes the store only for short reads of its own.
pub fn direct_op<I>(
    name: &'static str,
    method: &'static str,
    path: &'static str,
    summary: &'static str,
    f: fn(&App, I) -> Result<Value>,
) -> Op
where
    I: DeserializeOwned + JsonSchema + 'static,
{
    fn never(_: &Ctx, _: Empty) -> Result<Value> {
        Err(AppError::Internal("this operation runs outside a transaction".into()))
    }
    let mut o = op::<Empty, Value>(name, method, path, summary, never);
    o.schema = op::<I, Value>(name, method, path, summary, |_, _| unreachable!()).schema;
    o.direct = Some(Box::new(move |app, input| {
        let input: I = serde_json::from_value(input).map_err(|e| AppError::invalid(format!("invalid input: {e}")))?;
        f(app, input)
    }));
    o
}

pub fn op<I, O>(
    name: &'static str,
    method: &'static str,
    path: &'static str,
    summary: &'static str,
    f: fn(&Ctx, I) -> Result<O>,
) -> Op
where
    I: DeserializeOwned + JsonSchema + 'static,
    O: Serialize + 'static,
{
    let mut schema = schemars::schema_for!(I).to_value();
    if let Some(obj) = schema.as_object_mut() {
        obj.remove("$schema");
        obj.remove("title");
        obj.entry("type").or_insert(json!("object"));
        obj.entry("properties").or_insert(json!({}));
    }
    Op {
        name,
        method,
        path,
        summary,
        schema,
        audit: true,
        internal: false,
        agents: true,
        dated: false,
        prepare: None,
        direct: None,
        run: Box::new(move |ctx, input| {
            let input: I = serde_json::from_value(input).map_err(|e| AppError::invalid(format!("invalid input: {e}")))?;
            Ok(serde_json::to_value(f(ctx, input)?)?)
        }),
    }
}

pub fn registry() -> &'static [Op] {
    static REGISTRY: OnceLock<Vec<Op>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut ops = Vec::new();
        ops.extend(project::ops());
        ops.extend(process::ops());
        ops.extend(structure::ops());
        ops.extend(metrics::ops());
        ops.extend(item::ops());
        ops.extend(job::ops());
        ops.extend(event::ops());
        ops.extend(external::ops());
        ops.extend(decision::ops());
        ops.extend(attach::ops());
        ops.extend(report::ops());
        ops.extend(storage::ops());
        ops.extend(resources::ops());
        ops.extend(crate::publish::ops());
        ops.extend(crate::bypass::ops());
        ops.extend(crate::pause::ops());
        ops.extend(crate::person_keys::ops());
        // Results and reconciliations may cite file:// evidence: read it before the transaction.
        for o in &mut ops {
            if matches!(o.name, "job_complete" | "job_reconcile" | "external_submit" | "external_reconcile") {
                o.prepare = Some(storage::resolve_locators);
            }
        }
        ops
    })
}

pub fn find(name: &str) -> Option<&'static Op> {
    registry().iter().find(|o| o.name == name)
}

/// The operations callers outside the runtime may use: REST, MCP and OpenAPI are generated from these.
pub fn surface() -> impl Iterator<Item = &'static Op> {
    registry().iter().filter(|o| !o.internal)
}

/// The operations agents may call: MCP tools and the chat's tools.
pub fn agent_surface() -> impl Iterator<Item = &'static Op> {
    surface().filter(|o| o.agents)
}

/// An operation of the [`agent_surface`] by name.
pub fn find_for_agents(name: &str) -> Option<&'static Op> {
    agent_surface().find(|o| o.name == name)
}

/// Runs another operation inside the transaction of this one: what it reads is the same snapshot.
pub(crate) fn call_in(ctx: &Ctx, name: &str, input: Value) -> Result<Value> {
    let op = find(name).ok_or_else(|| AppError::NotFound(format!("unknown operation '{name}'")))?;
    if op.direct.is_some() {
        return Err(AppError::Internal(format!("'{name}' runs outside a transaction")));
    }
    (op.run)(ctx, input)
}

/// An operation of the [`surface`] by name.
pub fn find_public(name: &str) -> Option<&'static Op> {
    surface().find(|o| o.name == name)
}

/// Runs operations by name: the store itself, or the API of the desktop that owns it.
pub trait Runner: Send + Sync + 'static {
    fn call(&self, name: &str, input: Value, source: &'static str) -> Result<Value>;
}

impl Runner for App {
    fn call(&self, name: &str, input: Value, source: &'static str) -> Result<Value> {
        self.run(name, input, source)
    }
}

/// Shortens bulky fields so the audit log stays readable.
fn audit_detail(input: &Value) -> Value {
    // What looks like a credential is not kept in the history (see publish::scan).
    let input = &crate::publish::scan::redact(input);
    match input {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let v = match v {
                    Value::String(_) if k == "token" || k == "credential" => json!("<hidden>"),
                    Value::String(s) if s.len() > 300 => json!(format!("<{} characters>", s.len())),
                    Value::Object(_) | Value::Array(_) if k == "graph" => json!("<graph>"),
                    other => other.clone(),
                };
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

impl App {
    /// Runs one operation in a transaction. Mutating operations leave an audit record.
    pub fn run(&self, name: &str, input: Value, source: &'static str) -> Result<Value> {
        let op = find(name).ok_or_else(|| AppError::NotFound(format!("unknown operation '{name}'")))?;
        // What is a person's to do is refused to an agent, not only kept out of its list of tools.
        if !op.agents && matches!(source, "mcp" | "chat") {
            return Err(AppError::Forbidden(format!(
                "'{name}' is a person's to do, through the desktop: an agent cannot call it"
            )));
        }
        let mut input = if input.is_null() { json!({}) } else { input };
        // What a person only may change can need their key's touch: its signature comes with the
        // input (`step_up`) and is taken out of it here, before the operation reads its input.
        let asks_touch = !op.agents && op.mutating() && !crate::person_keys::exempt(source);
        let given = if asks_touch { input.as_object_mut().and_then(|m| m.remove("step_up")) } else { None };
        if let Some(direct) = &op.direct {
            if asks_touch {
                let mut conn = self.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                if let Some(touch) = crate::person_keys::step_up(self, &tx, op.name, &input, given)? {
                    crate::person_keys::record(&tx, op.name, &touch)?;
                    crate::person_keys::act_as(op, &mut input, &touch.signer);
                }
                crate::journal::drain(&tx)?;
                tx.commit()?;
            }
            let output = direct(self, input.clone())?;
            if op.mutating() {
                let mut conn = self.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                if op.audit {
                    let actor = input.get("actor").and_then(Value::as_str).unwrap_or("");
                    crate::journal::record_op(&tx, op.name, source, actor, None, None, &audit_detail(&input).to_string())?;
                } else {
                    crate::journal::drain(&tx)?;
                }
                tx.commit()?;
            }
            return Ok(output);
        }
        if op.dated
            && let Some(given) = input.get("as_of").and_then(Value::as_str).map(str::to_string)
        {
            let moment = crate::asof::parse(&given)?;
            if moment < crate::db::clock() {
                return self.run_at(op, input, moment, &given, source);
            }
            // A moment still to come is now.
            input["as_of"] = json!(crate::db::now());
        }
        if let Some(prepare) = op.prepare {
            prepare(self, &mut input)?;
        }
        let mut conn = self.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
        // A writer takes the write lock up front and waits its turn (busy timeout). A deferred transaction
        // would instead fail when another process, such as `tracegate mcp`, writes in between.
        let behavior = if op.mutating() { TransactionBehavior::Immediate } else { TransactionBehavior::Deferred };
        let tx = conn.transaction_with_behavior(behavior)?;
        let touch = if asks_touch { crate::person_keys::step_up(self, &tx, op.name, &input, given)? } else { None };
        if let Some(touch) = &touch {
            crate::person_keys::record(&tx, op.name, touch)?;
            // Who touched acts: not the name the call gave.
            crate::person_keys::act_as(op, &mut input, &touch.signer);
        }
        let ctx = Ctx {
            tx: &tx,
            app: self,
            source,
            refs: RefCell::default(),
            created: RefCell::default(),
            removed: RefCell::default(),
            signer: touch.map(|t| t.signer),
        };
        let result = (op.run)(&ctx, input.clone()).and_then(|output| {
            // A touch is about the run the operation acted on: journaled with it, in its proof.
            if let (Some(signer), Some(item)) = (&ctx.signer, ctx.refs.borrow().1.clone()) {
                crate::person_keys::about(&tx, &signer.touch_id, &item)?;
            }
            // What waits now, after the change: the wait history follows.
            if op.mutating() {
                crate::waits::sync(&ctx)?;
            }
            if op.mutating() && op.audit {
                let actor = ["actor", "author"].iter().find_map(|k| input.get(k).and_then(Value::as_str)).unwrap_or("");
                let refs = ctx.refs.borrow();
                let pick = |key: &str, touched: &Option<String>| {
                    touched.clone().or_else(|| input.get(key).and_then(Value::as_str).map(str::to_string))
                };
                crate::journal::record_op(
                    &tx,
                    op.name,
                    source,
                    actor,
                    pick("process_id", &refs.0).as_deref(),
                    pick("item_id", &refs.1).as_deref(),
                    &audit_detail(&input).to_string(),
                )?;
            }
            // Every row the operation changed is journaled before it commits (a reading operation
            // normally changes none; when it does, its rows are journaled all the same).
            crate::journal::drain(&tx)?;
            Ok(output)
        });
        let created = ctx.created.take();
        let removed = ctx.removed.take();
        match result {
            Ok(output) => {
                tx.commit()?;
                for path in removed {
                    let _ = std::fs::remove_file(path);
                }
                Ok(output)
            }
            Err(e) => {
                drop(tx);
                for path in created {
                    let _ = std::fs::remove_file(path);
                }
                Err(e)
            }
        }
    }
}

impl App {
    /// Brings the waits kept up to date with what waits now: when a workspace is opened, so that a
    /// wait from before (or from a version that kept none) starts its history then.
    pub(crate) fn sync_waits(&self) -> Result<()> {
        let mut conn = self.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ctx = Ctx {
            tx: &tx,
            app: self,
            source: "engine",
            refs: RefCell::default(),
            created: RefCell::default(),
            removed: RefCell::default(),
            signer: None,
        };
        crate::waits::sync(&ctx)?;
        drop(ctx);
        crate::journal::drain(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Makes a report as of an earlier moment, on the store rebuilt as it stood then, with the clock
    /// stopped at that moment.
    fn run_at(
        &self,
        op: &Op,
        input: Value,
        moment: chrono::DateTime<chrono::Utc>,
        given: &str,
        source: &'static str,
    ) -> Result<Value> {
        let key = moment.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut kept = self.as_of_store.lock().map_err(|_| AppError::Internal("store lock poisoned".into()))?;
        {
            let conn = self.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
            let read = conn.unchecked_transaction()?;
            crate::asof::check(&read, moment, given)?;
            if kept.as_ref().is_none_or(|(at, _)| *at != key) {
                *kept = Some((key.clone(), crate::asof::rebuild(&read, moment)?));
            }
        }
        let store = &mut kept.as_mut().expect("rebuilt").1;
        // Not committed: whatever a report might write is not kept in the store of that moment.
        let tx = store.transaction()?;
        let ctx = Ctx {
            tx: &tx,
            app: self,
            source,
            refs: RefCell::default(),
            created: RefCell::default(),
            removed: RefCell::default(),
            signer: None,
        };
        crate::db::at_moment(moment, || (op.run)(&ctx, input))
    }

    /// The engine's clock: fires the timers that are due and takes back the jobs of workers that
    /// stopped reporting. Called twice a second by the desktop that owns the store. Returns how much it did.
    pub fn tick(&self) -> Result<usize> {
        let mut conn = self.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
        let at = now();
        let due: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM jobs WHERE (status = 'running' AND lease_until < ?1)
                        OR (kind = 'timer' AND status = 'queued' AND due_at <= ?1))
                  + (SELECT COUNT(*) FROM schedules WHERE due_at IS NOT NULL AND due_at <= ?1)
                  + (SELECT COUNT(*) FROM start_conditions WHERE due_at <= ?1)",
            [&at],
            |r| r.get(0),
        )?;
        if due == 0 {
            return Ok(0);
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ctx = Ctx {
            tx: &tx,
            app: self,
            source: "engine",
            refs: RefCell::default(),
            created: RefCell::default(),
            removed: RefCell::default(),
            signer: None,
        };
        let done = crate::engine::expire_leases(&ctx)?
            + crate::engine::fire_timers(&ctx)?
            + crate::engine::fire_schedules(&ctx)?
            + crate::engine::check_start_conditions(&ctx)?;
        if done > 0 {
            crate::waits::sync(&ctx)?;
        }
        drop(ctx);
        crate::journal::drain(&tx)?;
        tx.commit()?;
        Ok(done)
    }
}

/// OpenAPI 3.1 description of the REST surface, generated from the registry.
pub fn openapi() -> Value {
    let mut paths = Map::new();
    let mut schemas = Map::new();
    for op in surface() {
        let mut schema = op.schema.clone();
        if let Some(defs) = schema.as_object_mut().and_then(|o| o.remove("$defs"))
            && let Value::Object(defs) = defs
        {
            schemas.extend(defs);
        }
        let path_params = op.path_params();
        let props = schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        let required: Vec<String> = schema
            .get("required")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let in_query = matches!(op.method, "GET" | "DELETE");
        let mut parameters = Vec::new();
        let mut body_props = Map::new();
        for (name, prop) in props {
            if path_params.contains(&name.as_str()) {
                parameters.push(json!({"name": name, "in": "path", "required": true, "schema": {"type": "string"},
                    "description": prop.get("description").cloned().unwrap_or(json!(""))}));
            } else if in_query {
                parameters.push(json!({"name": name, "in": "query", "required": required.contains(&name), "schema": prop}));
            } else {
                body_props.insert(name, prop);
            }
        }
        let mut operation = json!({
            "operationId": op.name,
            "summary": op.summary,
            "parameters": parameters,
            "responses": {
                "200": {"description": "Success", "content": {"application/json": {"schema": {"type": "object"}}}},
                "400": {"description": "Invalid input"},
                "404": {"description": "Not found"},
                "409": {"description": "Conflict with the current state"}
            }
        });
        if !in_query {
            let body_required: Vec<&String> = required.iter().filter(|r| !path_params.contains(&r.as_str())).collect();
            operation["requestBody"] = json!({"content": {"application/json": {"schema": {
                "type": "object", "properties": body_props, "required": body_required }}}});
        }
        let entry = paths.entry(format!("/api{}", op.path)).or_insert_with(|| json!({}));
        entry[op.method.to_lowercase()] = operation;
    }
    paths.insert(
        "/api/documents/upload".into(),
        json!({"post": {"operationId": "document_upload", "summary": "Multipart form of document_add: field `file` plus the same text fields.",
            "requestBody": {"content": {"multipart/form-data": {"schema": {"type": "object"}}}},
            "responses": {"200": {"description": "The created document"}}}}),
    );
    paths.insert(
        "/api/documents/{document_id}/content".into(),
        json!({"get": {"operationId": "document_download", "summary": "Raw bytes of document_read, for browsers.",
            "parameters": [{"name": "document_id", "in": "path", "required": true, "schema": {"type": "string"}}],
            "responses": {"200": {"description": "The file content"}}}}),
    );
    let doc = json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Tracegate API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Map processes (BPMN 2.0, VSM or both), track items through their states and gates, and attach notes and documents. Every operation is also an MCP tool of the same name at /mcp."
        },
        "paths": paths,
        "components": {"schemas": schemas}
    });
    // Schemas were hoisted out of each operation, so point the references at the shared section.
    let text = doc.to_string().replace("#/$defs/", "#/components/schemas/");
    serde_json::from_str(&text).unwrap_or(doc)
}
