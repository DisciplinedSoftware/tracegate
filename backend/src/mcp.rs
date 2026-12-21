//! MCP surface: every public operation of the registry is a tool of the same name. The desktop
//! that owns the workspace serves it over Streamable HTTP at `/mcp` on its loopback address;
//! `tracegate mcp` serves it on stdio for clients that start a program, forwarding each call to
//! that running desktop rather than opening the store itself.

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
use crate::ops::{self, Runner};

/// What an MCP client is told about Tracegate; the desktop's chats tell their models the same.
pub const INSTRUCTIONS: &str = "Tracegate maps processes and tracks items through them. \
A process is a diagram of nodes (actions, gates, events; BPMN 2.0 and VSM kinds can be mixed) joined by edges. \
A template is a process definition used as a starting point. An item is the thing being tracked, e.g. one codebase being ported. \
An item's stay in a node is a state: pending (waiting for a manual start), active, or closed. \
Typical flow: template_list -> process_create_from_template -> item_create -> item_get (see tracking.actions for what can be done next) -> \
state_close with `outcome` on gates (an outcome may loop back for rework) -> note_add / document_add to attach evidence to a gate or action. \
A run (an item in progress) is held and ended as a whole: item_pause (nothing of it is handed out and nobody moves it until item_resume) and item_stop (ends it for good, as stopped). \
A manual action or a manual gate tells the person what to do in its `description` and can ask for named things in `data.asks` (a list of { name, type, description, required }): \
an artifact (the default type) is handed in with document_add (`item_id` and `ask`) while the step is open, and what was handed in is kept as `<node id>.evidence`; \
a statement to confirm (`type: confirm`) or a short answer (`type: text`) comes with the close, as `answers` of state_close (`true` for a statement, the text for an answer, by name), and is kept as `<node id>.answers`; \
state_close is refused until the required ones are there; \
a later step names the artifacts it needs to see in `data.uses`. tracking.actions gives `description`, `asks` (with what was handed in) and `uses` (the latest of each) for every open step. \
A step with a command is given the artifacts it `uses` as files ($TG_GIVEN_<NAME>, all listed in the JSON file $TG_ALL_GIVEN). A command that waits to be started (`run` with `trigger: manual`) can ask for artifacts as well: \
they are handed in while it waits, state_start is refused until they are there, and the command is given them and decides (allow_failure and a gate on <node id>.ok send a refused one back). \
report_overview gives the status of every item. Call meta_kinds for the node and edge kinds and a glossary. \
To map a process as code, pass YAML, JSON or BPMN 2.0 XML in `source` to process_create or process_import; node positions may be omitted. \
Scripts a BPMN file keeps in files of their own go in `resources` (file name -> text). \
Processes can execute: an action with `run` (a command) is queued as a job for a pool of workers, a flow with a `condition` lets its gate decide from the item's variables, \
a timer event closes by itself, and everything else waits for a person (a manual action, closed with state_close). \
Each action in tracking.actions says who it waits for (`performer`), shows its `job`, and gives a `problem` when a person has to step in; job_retry, job_cancel and item_update (variables) are the ways to step in. \
Commands run on the desktop's own workers, on the owner's machine; nothing outside it takes jobs. Work done outside is modeled as an external action, which a responder claims and answers (external_*). \
Processes belong to projects (project_list, project_create); process_create takes a `project_id`, and items may join a campaign of their project (campaign_create, `campaign_id` on item_create). \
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
    runner: Arc<dyn Runner>,
}

impl TracegateMcp {
    pub fn new(runner: Arc<dyn Runner>) -> Self {
        TracegateMcp { runner }
    }
}

pub fn tools() -> Vec<Tool> {
    ops::agent_surface()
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
        let Some(op) = ops::find_for_agents(&request.name) else {
            return Err(McpError::invalid_params(format!("unknown tool '{}'", request.name), None));
        };
        let input = Value::Object(request.arguments.unwrap_or_default());
        let runner = self.runner.clone();
        let outcome = tokio::task::spawn_blocking(move || runner.call(op.name, input, "mcp"))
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

/// The MCP endpoint of the owner: it answers only requests addressed to a local host name.
pub fn http_service(app: Arc<App>, allowed_hosts: Vec<String>) -> StreamableHttpService<TracegateMcp, LocalSessionManager> {
    let config = StreamableHttpServerConfig::default()
        .with_max_request_body_bytes(ops::attach::MAX_DOCUMENT_BYTES * 3 / 2)
        .with_allowed_hosts(allowed_hosts);
    StreamableHttpService::new(move || Ok(TracegateMcp::new(app.clone())), Default::default(), config)
}

/// Serves MCP on stdin/stdout until the client disconnects. Each call goes to `runner`: for
/// `tracegate mcp`, the desktop that owns the workspace.
pub async fn serve_stdio(runner: Arc<dyn Runner>) -> anyhow::Result<()> {
    use rmcp::ServiceExt;
    let service = TracegateMcp::new(runner).serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
