// Drives Tracegate through MCP only, with the official MCP client SDK:
// node --import ./auth.mjs mcp.mjs <path to the tracegate binary> <workspace of the running desktop>
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import assert from "node:assert/strict";
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const [bin, dataDir] = process.argv.slice(2);

const client = new Client({ name: "tracegate-e2e", version: "1.0.0" });
await client.connect(new StreamableHTTPClientTransport(new URL(base + "/mcp")));
console.log("server:", client.getServerVersion(), "| instructions:", client.getInstructions()?.slice(0, 60) + "…");

// Parity over the wire: every REST operation is an MCP tool and the other way round, except the
// browser forms of two operations and sharing, a person's own decision (share_status is a tool),
// and people's keys: registered and touched by a person, in a browser.
const { tools } = await client.listTools();
const openapi = await (await fetch(base + "/api/openapi.json")).json();
const restOps = Object.values(openapi.paths).flatMap((p) => Object.values(p).map((o) => o.operationId));
const transportOnly = ["document_upload", "document_download"]; // browser forms of document_add / document_read
// Confirming, approving and settling a bypass are a person's too; an agent may ask for one, and read.
const bypassByPerson = ["bypass_confirm", "bypass_approve", "bypass_refuse", "bypass_withdraw", "bypass_configure", "bypass_rule", "bypass_people"];
const personOnly = restOps.filter((o) => (o.startsWith("share_") && o !== "share_status") || bypassByPerson.includes(o) || o.startsWith("person_"));
assert.ok(personOnly.includes("person_key_add") && personOnly.includes("person_keys_policy"), personOnly.join());
assert.ok(personOnly.includes("share_publish_now") && personOnly.includes("share_link_create"), personOnly.join());
assert.ok(bypassByPerson.every((o) => restOps.includes(o)), "every bypass step a person takes is a REST route");
const names = tools.map((t) => t.name).sort();
assert.deepEqual(names, restOps.filter((o) => !transportOnly.includes(o) && !personOnly.includes(o)).sort());
console.log(`tools: ${tools.length}, the REST operations but ${personOnly.length} for sharing and bypass, and people's keys, which a person decides`);

const call = async (name, args = {}) => {
  const r = await client.callTool({ name, arguments: args });
  if (r.isError) throw new Error(r.content[0].text);
  return r.structuredContent;
};
const fails = async (name, args) => {
  const r = await client.callTool({ name, arguments: args });
  assert.equal(r.isError, true, `${name} should fail`);
  return r.content[0].text;
};

// Template -> process -> item.
const { templates } = await call("template_list");
const tpl = templates.find((t) => t.name.startsWith("Codebase port"));
const proc = await call("process_create_from_template", { template_id: tpl.id, name: "Port of the mesh library (via MCP)" });
const item = await call("item_create", { process_id: proc.id, name: "mesh-kernel", external_ref: "https://git.example.com/mesh", actor: "agent" });
assert.deepEqual(item.tracking.current.map((v) => v.node_name), ["Fortran inventory"]);

// Walk it: the agent reads tracking.actions and decides.
const close = (args) => call("state_close", { item_id: item.id, actor: "agent", ...args });
await close({});
console.log("gate without outcome ->", await fails("state_close", { item_id: item.id }));
await close({ outcome: "yes" });
await close({});
let view = await close({ outcome: "yes" });
assert.equal(view.tracking.current[0].node_name, "Wait for Rust commit");
await close({}); await close({});
view = await close({ outcome: "no", note: "unit tests fail on big-endian" }); // rework loop
assert.equal(view.tracking.current[0].node_name, "Wait for Rust commit");
assert.equal(view.tracking.rework_count, 1);
assert.equal(view.tracking.actions[0].outcomes.length, 1);

// Notes and documents on a gate and on an action, including a binary upload.
await call("note_add", { item_id: item.id, node_id: "checks_pass", body: "Tracked in issue 17.", author: "agent" });
const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==", "base64");
const doc = await call("document_add", { item_id: item.id, node_id: "cargo_checks", name: "failure.png", content_base64: png.toString("base64"), author: "agent" });
assert.equal(doc.media_type, "image/png"); assert.equal(doc.size, png.length);
const read = await call("document_read", { document_id: doc.id });
assert.equal(read.encoding, "base64"); assert.deepEqual(Buffer.from(read.content, "base64"), png);
await call("document_add", { process_id: proc.id, node_id: "sign_off", name: "sign-off-checklist.md", text: "- [ ] evidence attached\n- [ ] owner named\n" });
view = await call("item_get", { item_id: item.id });
assert.equal(view.attachments.checks_pass.item_notes, 2);
assert.equal(view.attachments.cargo_checks.item_documents, 1);
assert.equal(view.attachments.sign_off.process_documents, 1);

// Map a process as code, then refine it with the granular tools, then make a template of it.
const mapped = await call("process_create", { source: `name: Hotfix\nnodes:\n  - {id: start, kind: "bpmn:startEvent"}\n  - {id: fix, kind: "bpmn:task", name: Fix}\n  - {id: ok, kind: "bpmn:exclusiveGateway", name: "Verified?", trigger: manual}\nedges:\n  - {from: start, to: fix}\n  - {from: fix, to: ok}\n  - {from: ok, to: fix, name: "no"}\n` });
const end = await call("node_add", { process_id: mapped.id, kind: "bpmn:endEvent", name: "Released", description: "Shipped to users." });
await call("edge_add", { process_id: mapped.id, source: "ok", target: end.node.id, name: "yes" });
await call("node_update", { process_id: mapped.id, node_id: "fix", description: "Smallest change that fixes it." });
const checked = await call("process_validate", { process_id: mapped.id });
assert.deepEqual(checked.warnings, []);
const bpmn = await call("process_export", { process_id: mapped.id, format: "bpmn" });
assert.ok(bpmn.source.includes("<bpmn:exclusiveGateway") && bpmn.source.includes('tracegate:trigger="manual"'));
const made = await call("template_create_from_process", { process_id: mapped.id, name: "Hotfix template" });
assert.equal(made.kind, "template");
// Manual gate: reached as pending, started explicitly.
const hot = await call("item_create", { process_id: mapped.id, name: "CVE fix" });
view = await call("state_close", { item_id: hot.id });
assert.equal(view.tracking.pending[0].node_name, "Verified?");
view = await call("state_start", { item_id: hot.id, actor: "agent" });
view = await call("state_close", { item_id: hot.id, outcome: "yes" });
assert.equal(view.status, "completed");

// Execution through MCP: an agent maps an executable process; commands run only on the desktop's own
// workers, so an MCP client cannot take a job. It steps in the way a person does.
// (The desktop's worker serves "default" and never sees the pool "agents".)
assert.ok(!names.some((n) => ["job_claim", "job_heartbeat", "job_complete", "job_fail"].includes(n)), "workers' operations are not tools");
const runnable = await call("process_create", { source: `name: Reviewed change
nodes:
  - {id: review, kind: "bpmn:task", name: Review, run: {command: "review the diff and report findings", pool: agents}}
  - {id: clean, kind: "bpmn:exclusiveGateway", name: "Clean?"}
  - {id: merge, kind: "bpmn:task", name: Merge}
  - {id: rework, kind: "bpmn:task", name: Rework}
edges:
  - {from: review, to: clean}
  - {from: clean, to: merge, name: "yes", condition: "review.findings = 0"}
  - {from: clean, to: rework, name: "no"}
` });
assert.equal(runnable.resolved.review.performer, "worker");
assert.equal(runnable.resolved.clean.performer, "engine");
const change = await call("item_create", { process_id: runnable.id, name: "PR 42" });
const queued = change.tracking.actions[0].job;
assert.equal(queued.status, "queued");
const refused = await client.callTool({ name: "job_claim", arguments: { worker: "review-agent", pools: ["agents"] } }).catch((e) => ({ isError: true, e }));
assert.ok(refused.isError, "job_claim is not served over MCP");
await call("job_cancel", { job_id: queued.id, actor: "review-agent" });
await call("state_close", { item_id: change.id, actor: "review-agent", variables: { review: { findings: 2 } } });
view = await call("item_get", { item_id: change.id });
assert.deepEqual(view.tracking.current.map((v) => v.node_name), ["Rework"], "the engine decided the gate from what the agent recorded");
assert.equal(view.variables.review.findings, 2);
console.log("an MCP client cannot be a worker; it cancelled the job and recorded the result, and the engine decided the gate");

const overview = await call("report_overview");
console.log("overview:", overview.summary, overview.items.map((i) => `${i.name}: ${i.status} @ ${i.current.map((c) => c.node_name).join("+") || "-"}`));
const audit = await call("audit_list", { item_id: item.id, limit: 3 });
assert.ok(audit.entries.every((e) => e.source === "mcp"));
await client.close();

// Same tools over stdio: `tracegate mcp` attaches to the desktop that runs the workspace.
const stdio = new Client({ name: "tracegate-e2e-stdio", version: "1.0.0" });
await stdio.connect(new StdioClientTransport({ command: bin, args: ["--data-dir", dataDir, "mcp"] }));
assert.equal((await stdio.listTools()).tools.length, tools.length);
const viaStdio = await stdio.callTool({ name: "item_get", arguments: { item_id: item.id } });
assert.equal(viaStdio.structuredContent.tracking.rework_count, 1);
await stdio.callTool({ name: "note_add", arguments: { item_id: item.id, body: "Added over stdio.", author: "agent" } });
// Two processes writing to the same data at once: every write must land.
const post = (path, body) => fetch(`${base}/api${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
const writes = [];
for (let i = 0; i < 40; i++) {
  writes.push(stdio.callTool({ name: "note_add", arguments: { item_id: item.id, body: `stdio ${i}` } }).then((r) => !r.isError));
  writes.push(post("/notes", { item_id: item.id, body: `rest ${i}` }).then((r) => r.ok));
}
assert.ok((await Promise.all(writes)).every(Boolean), "no write was lost");
await stdio.close();
const all = await (await fetch(`${base}/api/notes?item_id=${item.id}&node_id=`)).json();
assert.equal(all.notes.filter((n) => /^(stdio|rest) \d+$/.test(n.body)).length, 80);
const seen = await (await fetch(`${base}/api/notes?item_id=${item.id}&node_id=`)).json();
assert.ok(seen.notes.some((n) => n.body === "Added over stdio."), "the desktop holds what was written over stdio");
// A call over stdio reaches the desktop as an agent's, though it goes there over REST: what is a
// person's to do is refused to it, and its writes are recorded as an agent's.
const stdioAudit = await (await fetch(`${base}/api/audit?item_id=${item.id}&limit=1000`)).json();
const stdioNote = stdioAudit.entries.find((e) => e.op === "note_add" && e.detail?.body === "Added over stdio.");
assert.equal(stdioNote?.source, "mcp", JSON.stringify(stdioNote));
assert.ok(stdioAudit.entries.some((e) => e.op === "note_add" && e.source === "rest"), "the REST writes stay a person's");
console.log("stdio: ok");
