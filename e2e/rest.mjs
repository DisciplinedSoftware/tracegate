// The porting scenario through the REST API: template -> process -> items,
// rework loops, notes and documents, reporting. Leaves two items for ui.mjs.
import assert from "node:assert/strict";
import fs from "node:fs";
import { BpmnModdle } from "bpmn-moddle";
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dir = process.env.E2E_DIR ?? ".";

async function call(method, path, body, headers = {}) {
  const response = await fetch(`${base}/api${path}`, {
    method,
    headers: body === undefined ? headers : { "content-type": "application/json", ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: response.status, body: await response.json() };
}
const ok = async (...args) => {
  const r = await call(...args);
  assert.equal(r.status, 200, `${args[0]} ${args[1]}: ${JSON.stringify(r.body)}`);
  return r.body;
};
const current = (item) => item.tracking.current.map((v) => v.node_name);

const { templates } = await ok("GET", "/templates");
const template = templates.find((t) => t.name.startsWith("Codebase port"));
assert.ok(template, "the seeded porting template exists");
const proc = await ok("POST", `/templates/${template.id}/processes`, { name: "Port of the hydro solver" });
assert.deepEqual(proc.warnings, []);
assert.equal(proc.rework_edges.length, 5);
assert.equal(proc.attachments.files_mapped.process_notes, 1, "guidance notes are copied from the template");

const core = await ok("POST", "/items", { process_id: proc.id, name: "hydro-core", external_ref: "https://git.example.com/hydro/core", actor: "pl" });
const io = await ok("POST", "/items", { process_id: proc.id, name: "hydro-io", actor: "pl" });
assert.deepEqual(current(core), ["Fortran inventory"]);
const close = (item, body) => ok("POST", `/items/${item.id}/states/close`, body);

// Setup phase, with one trip through "Fix setup".
assert.deepEqual(current(await close(core, { actor: "ci" })), ["All files mapped?"]);
const refused = await call("POST", `/items/${core.id}/states/close`, {});
assert.equal(refused.status, 400);
assert.match(refused.body.error.message, /exactly one outcome.*'yes' \(to Reference outputs\), 'no' \(to Fix setup\)/);
assert.deepEqual(current(await close(core, { outcome: "no", actor: "pl", note: "3 include files not mapped" })), ["Fix setup"]);
assert.deepEqual(current(await close(core, { actor: "pl" })), ["Fortran inventory"]);
await close(core, { actor: "ci" });
await close(core, { outcome: "yes", actor: "pl" });
await close(core, { actor: "ci" });
assert.deepEqual(current(await close(core, { outcome: "yes" })), ["Wait for Rust commit"]);
// Verification phase, sent back once from the tolerance gate.
await close(core, { actor: "git-hook" });
await close(core, { actor: "ci" });
await close(core, { outcome: "yes" });
await close(core, { actor: "ci" });
const bad = await call("POST", `/items/${core.id}/states/close`, { outcome: "maybe" });
assert.equal(bad.status, 400);
// The outcome names the state the item lands in, past the unnamed merge gate.
assert.match(bad.body.error.message, /'no' \(to Wait for Rust commit\)/);
let view = await close(core, { outcome: "no", actor: "pl", note: "max relative error 3e-4, tolerance 1e-6" });
assert.deepEqual(current(view), ["Wait for Rust commit"]);
assert.equal(view.tracking.rework_count, 2);
assert.equal(view.tracking.nodes.wait_commit.visits, 2);

// Evidence: a note, an uploaded file (multipart, as the browser does it) and a link.
await ok("POST", "/notes", { item_id: core.id, node_id: "numerical_equivalence", body: "Mismatch isolated to the Bessel routine.", author: "pl" });
const form = new FormData();
form.set("item_id", core.id);
form.set("node_id", "numerical_equivalence");
form.set("author", "ci");
form.set("file", new Blob(["case,rel_error\nbessel_j0,3.1e-4\n"], { type: "text/csv" }), "compare.csv");
const uploaded = await (await fetch(`${base}/api/documents/upload`, { method: "POST", body: form })).json();
assert.equal(uploaded.media_type, "text/csv");
const download = await fetch(`${base}/api/documents/${uploaded.id}/content`);
assert.equal(await download.text(), "case,rel_error\nbessel_j0,3.1e-4\n");
assert.match(download.headers.get("content-security-policy"), /sandbox/);
await ok("POST", "/documents", { item_id: core.id, node_id: "cargo_checks", url: "https://ci.example.com/run/42", name: "CI run 42" });
view = await ok("GET", `/items/${core.id}`);
assert.deepEqual(view.attachments.numerical_equivalence, { process_notes: 0, process_documents: 0, item_notes: 1, item_documents: 1 });

await close(io, { actor: "ci" });

// Reporting.
const overview = await ok("GET", "/reports/overview");
assert.equal(overview.summary.by_status.in_progress, 2);
assert.equal(overview.summary.rework_loops, 2);
const row = overview.items.find((i) => i.item_id === core.id);
assert.equal(row.current[0].node_name, "Wait for Rust commit");
assert.equal(row.notes, 3);
assert.equal(row.documents, 2);
const report = await ok("GET", `/reports/processes/${proc.id}`);
assert.equal(report.nodes.find((n) => n.node_id === "files_mapped").items_here[0].item_name, "hydro-io");
const audit = await ok("GET", "/audit", undefined);
assert.ok(audit.entries.some((e) => e.op === "state_close" && e.actor === "git-hook" && e.source === "rest"));

// A page on another site must not be able to change anything.
const foreign = await call("POST", `/items/${io.id}/states/close`, {}, { origin: "https://evil.example" });
assert.equal(foreign.status, 403);
const crossSite = await call("POST", `/items/${io.id}/states/close`, {}, { "sec-fetch-site": "cross-site", origin: base });
assert.equal(crossSite.status, 403);
const sameOrigin = await call("PATCH", `/items/${io.id}`, { description: "I/O layer" }, { origin: base });
assert.equal(sameOrigin.status, 200);
// Behind the development proxy the Host differs from the Origin, and the browser's own statement decides.
const viaProxy = await call("PATCH", `/items/${io.id}`, { description: "I/O layer" }, { "sec-fetch-site": "same-origin", origin: "http://localhost:5173" });
assert.equal(viaProxy.status, 200);

// Editing as code: fetch the YAML, change it, put it back.
const yaml = await ok("GET", `/processes/${proc.id}/source?format=yaml`);
const edited = yaml.source.replace("name: Sign-off", "name: Owner sign-off");
assert.notEqual(edited, yaml.source);
const recoded = await ok("PUT", `/processes/${proc.id}/source`, { source: edited, format: "yaml", expected_version: yaml.version });
assert.equal(recoded.graph.nodes.find((n) => n.id === "sign_off").name, "Owner sign-off");
assert.equal(recoded.version, yaml.version + 1);
proc.graph = recoded.graph;

// The BPMN 2.0 export is checked with bpmn-moddle, the parser behind bpmn.io and Camunda Modeler:
// it must load without a single warning, for plain BPMN, for the VSM mix, and for lanes with artifacts.
const moddle = new BpmnModdle();
const lanes = await ok("POST", "/processes", { source: fs.readFileSync(new URL("./lanes.yaml", import.meta.url), "utf8") });
const vsm = templates.find((t) => t.name.startsWith("Delivery"));
for (const [id, flowNodes] of [[proc.id, 18], [vsm.id, 9], [lanes.id, 4]]) {
  const exported = await ok("GET", `/processes/${id}/source?format=bpmn`);
  const { rootElement, warnings } = await moddle.fromXML(exported.source);
  assert.deepEqual(warnings.map((w) => w.message), [], `bpmn-moddle warnings for ${exported.file_name}`);
  const process = rootElement.rootElements.find((e) => e.$type === "bpmn:Process");
  const nodes = process.flowElements.filter((e) => e.$instanceOf("bpmn:FlowNode"));
  assert.equal(nodes.length, flowNodes, `${exported.file_name}: flow nodes`);
  const flows = process.flowElements.filter((e) => e.$type === "bpmn:SequenceFlow");
  assert.ok(flows.every((f) => f.sourceRef && f.targetRef), "every sequence flow resolves both ends");
  const shapes = rootElement.diagrams[0].plane.planeElement.filter((e) => e.$type === "bpmndi:BPMNShape");
  assert.ok(shapes.every((sh) => sh.bpmnElement && sh.bounds), "every shape points at an element and has bounds");
}
assert.equal((await call("DELETE", `/processes/${lanes.id}`)).status, 200);

// Code round trip: export as BPMN 2.0 and import it into a new process unchanged.
const bpmn = await ok("GET", `/processes/${proc.id}/source?format=bpmn`);
const copy = await ok("POST", "/processes", { name: "Round trip", source: bpmn.source });
assert.deepEqual(copy.graph, proc.graph);
assert.equal((await call("DELETE", `/processes/${copy.id}`)).status, 200);

fs.mkdirSync(dir, { recursive: true });
fs.writeFileSync(`${dir}/ids.json`, JSON.stringify({ process: proc.id, core: core.id, io: io.id }));
console.log(`rest: ok (${overview.items.length} items, ${overview.summary.rework_loops} rework loops)`);
