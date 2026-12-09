//! MCP surface: every operation of the registry is a tool of the same name,
//! over Streamable HTTP (`/mcp` on the server) or stdio (`tracegate mcp`).

use std::sync::Arc;

use rmcp::ErrorData as McpError;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::Value;

use crate::db::App;
use crate::ops;

const INSTRUCTIONS: &str = "Tracegate maps processes and tracks items through them. \
A process is a diagram of nodes (actions, gates, events; BPMN 2.0 and VSM kinds can be mixed) joined by edges. \
A template is a process definition used as a starting point. An item is the thing being tracked, e.g. one codebase being ported. \
An item's stay in a node is a state: pending (waiting for a manual start), active, or closed. \
Typical flow: template_list -> process_create_from_template -> item_create -> item_get (see tracking.actions for what can be done next) -> \
state_close with `outcome` on gates (an outcome may loop back for rework) -> note_add / document_add to attach evidence to a gate or action. \
report_overview gives the status of every item. Call meta_kinds for the node and edge kinds and a glossary. \
To map a process as code, pass YAML, JSON or BPMN 2.0 XML in `source` to process_create or process_import; node positions may be omitted. \
Scripts a BPMN file keeps in files of their own go in `resources` (file name -> text). \
Processes can execute: an action with `run` (a command) is queued as a job for a pool of workers, a flow with a `condition` lets its gate decide from the item's variables, \
a timer event closes by itself, and everything else waits for a person (a manual action, closed with state_close). \
Each action in tracking.actions says who it waits for (`performer`), shows its `job`, and gives a `problem` when a person has to step in; job_retry, job_cancel and item_update (variables) are the ways to step in. \
To be a worker yourself: job_claim with your pools, do what `spec.command` says (for a script task, `spec.script` is the script the command runs as $TG_SCRIPT, and the `output` you report becomes variables; \
a job with `spec.conditions` asks for the conditions in `spec.env.TG_CONDITIONS`, a JSON object of flow id and condition text: report `output` as { flow id: true or false }; with `spec.asks` the one condition is the state's own, keyed by that word), then job_complete (exit_code, output) or job_fail. \
BPMN beyond tasks and gates executes too: sub-processes (nodes with `parent`), boundary events (`attached_to`), call activities (child items in another process), \
message and signal events (message_publish with a `key` to pick the item and a `ttl` to keep it, signal_publish, subscription_list), event-based gates, multi-instance and loop actions, compensation, error and terminate end events, \
event sub-processes (tracking.event_subs lists the ones that can start; event_sub_start starts one by hand), events with several definitions (`data.events`, with `parallel` when all are needed), transactions with cancel events, ad-hoc sub-processes (step_start starts one of the `steps` listed in tracking.actions), complex gates, \
timers by duration (also months and years), date, cycle or cron expression, start events, receive tasks and event-based gates that create items by themselves (timer, message, signal, condition with condition_publish), script tasks run by workers, \
business-rule tasks with a decision table of their own or a decision of an imported DMN file (decision_import, decision_list, decision_evaluate to try one out; `data.decision_ref` names it), \
FEEL wherever an expression starts with `=`, and conditions in javascript, python or groovy that a worker evaluates (on flows, loops, completion and conditional events); \
a start that needs several events (a parallel multiple start event, a parallel event-based gate) remembers them per correlation key until all have come (subscription_list shows them as `starts`); \
meta_kinds explains the settings under `bpmn`. A state in tracking.inside only holds inner states; address states by visit_id when several are open.";

#[derive(Clone)]
pub struct TracegateMcp {
    app: Arc<App>,
}

impl TracegateMcp {
    pub fn new(app: Arc<App>) -> Self {
        TracegateMcp { app }
    }
}

pub fn tools() -> Vec<Tool> {
    ops::registry()
        .iter()
        .map(|op| {
            let schema = op.schema.as_object().cloned().unwrap_or_default();
            let annotations = ToolAnnotations::new()
                .read_only(!op.mutating())
                .destructive(op.method == "DELETE")
                .idempotent(matches!(op.method, "GET" | "PUT" | "DELETE"))
                .open_world(false);
            Tool::new(op.name, op.summary, Arc::new(schema)).annotate(annotations)
        })
        .collect()
}

impl ServerHandler for TracegateMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("tracegate", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let Some(op) = ops::find(&request.name) else {
            return Err(McpError::invalid_params(format!("unknown tool '{}'", request.name), None));
        };
        let input = Value::Object(request.arguments.unwrap_or_default());
        let app = self.app.clone();
        let outcome = tokio::task::spawn_blocking(move || app.run(op.name, input, "mcp"))
            .await
            .map_err(|e| McpError::internal_error(format!("operation panicked: {e}"), None))?;
        Ok(match outcome {
            Ok(value) => CallToolResult::structured(value),
            // The call was understood but could not be done: the caller should read why.
            Err(e) => CallToolResult::error(vec![ContentBlock::text(format!("{}: {e}", e.code()))]),
        }
        .into())
    }
}

pub fn http_service(
    app: Arc<App>,
    allowed_hosts: Option<Vec<String>>,
) -> StreamableHttpService<TracegateMcp, LocalSessionManager> {
    let config = StreamableHttpServerConfig::default().with_max_request_body_bytes(ops::attach::MAX_DOCUMENT_BYTES * 3 / 2);
    let config = match allowed_hosts {
        Some(hosts) => config.with_allowed_hosts(hosts),
        None => config.disable_allowed_hosts(),
    };
    StreamableHttpService::new(move || Ok(TracegateMcp::new(app.clone())), Default::default(), config)
}

/// Serves MCP on stdin/stdout until the client disconnects.
pub async fn serve_stdio(app: Arc<App>) -> anyhow::Result<()> {
    use rmcp::ServiceExt;
    let service = TracegateMcp::new(app).serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
