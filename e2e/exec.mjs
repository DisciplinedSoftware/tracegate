// The execution engine with the desktop's own workers and real commands:
//   node --import ./auth.mjs exec.mjs <path to the tracegate binary>
// Expects the desktop at TRACEGATE_URL to run its seeded workspace with `--workers 1` (its worker
// serves the pool "default"), started by run.sh: this check kills it mid-job and starts it again.
// Commands run only on the desktop's own workers; there are no worker processes to start.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { BpmnModdle } from "bpmn-moddle";
import { crash, startAgain } from "./desktop.mjs";
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dir = fs.realpathSync(process.env.E2E_DIR ?? ".");
const [bin] = process.argv.slice(2);

async function call(method, route, body, { server = base, headers = {} } = {}) {
  const response = await fetch(`${server}/api${route}`, {
    method,
    headers: body === undefined ? headers : { "content-type": "application/json", ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text(); // a refusal (401, 405) may have no body
  return { status: response.status, body: text ? JSON.parse(text) : null, headers: response.headers };
}
const ok = async (...args) => {
  const r = await call(...args);
  assert.equal(r.status, 200, `${args[0]} ${args[1]}: ${JSON.stringify(r.body)}`);
  return r.body;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, probe, ms = 30000) {
  const deadline = Date.now() + ms;
  for (;;) {
    const value = await probe();
    if (value) return value;
    assert.ok(Date.now() < deadline, `timed out waiting for ${what}`);
    await sleep(100);
  }
}
const current = (item) => item.tracking.current.map((v) => v.node_name);
const item = (id, opts) => ok("GET", `/items/${id}`, undefined, opts);

// 1. Built-in worker: the seeded example runs by itself up to the manual action. ------------------
const { templates } = await ok("GET", "/templates");
const template = templates.find((t) => t.name.startsWith("Automated checks"));
const auto = await ok("POST", `/templates/${template.id}/processes`, { name: "Automated checks of the solver" });
assert.deepEqual(auto.warnings, []);
const first = await ok("POST", "/items", { process_id: auto.id, name: "solver-core" });
const resting = await until("the manual action", async () => {
  const i = await item(first.id);
  return current(i).includes("Sign-off") && i;
});
assert.equal(resting.tracking.rework_count, 1, "the checks failed once and looped back by themselves");
assert.equal(resting.variables.checks.run, 2);
assert.equal(resting.variables.checks.worker, "desktop");
assert.equal(resting.variables.measure.score, 0.97);
assert.equal(resting.tracking.actions[0].performer, "person");
assert.deepEqual(resting.tracking.problems, []);
const { documents } = await ok("GET", `/documents?item_id=${first.id}`);
const names = documents.map((d) => d.name);
for (const expected of ["inventory.txt", "prepare run 1 attempt 1.log", "checks run 1 attempt 1.log", "checks run 2 attempt 1.log"]) {
  assert.ok(names.includes(expected), `${expected} is attached: ${names}`);
}
const log = await (await fetch(`${base}/api/documents/${resting.tracking.jobs.checks.log_document_id}/content`)).text();
assert.match(log, /checking solver-core, run 2/);
assert.match(log, /# exit code 0/);
const history = await ok("GET", `/items/${first.id}/history`);
const order = history.events.map((e) => e.text);
const at = (needle) => order.findIndex((t) => t.includes(needle));
assert.ok(at("Queued for pool 'default'") < at("Attempt 1 of 'Prepare' started"), "history keeps cause before effect");
assert.ok(at("Command of 'Prepare' finished") < at("Closed 'Prepare'"));
// The engine waits for a person here, however long: nothing moves until the sign-off is closed.
await sleep(600);
assert.deepEqual(current(await item(first.id)), ["Sign-off"]);
await ok("POST", `/items/${first.id}/states/close`, { actor: "pl", note: "Logs reviewed." });
const done = await ok("POST", `/items/${first.id}/states/close`, { outcome: "yes", actor: "pl" });
assert.equal(done.status, "completed");
console.log("built-in worker: ran the example to the manual action; a person closed it");

// What makes the process executable is written as standard BPMN where BPMN has a place for it:
// bpmn-moddle (the parser of bpmn.io and Camunda Modeler) reads it back without a warning.
const exported = await ok("GET", `/processes/${auto.id}/source?format=bpmn`);
const parsed = await new BpmnModdle().fromXML(exported.source);
assert.deepEqual(parsed.warnings.map((w) => w.message), []);
const bpmnProcess = parsed.rootElement.rootElements.find((e) => e.$type === "bpmn:Process");
assert.equal(bpmnProcess.isExecutable, true);
const element = (id) => bpmnProcess.flowElements.find((e) => e.id === id);
assert.equal(element("e_checks_pass_measure").conditionExpression.body, "=checks.ok");
assert.equal(element("checks_pass").default.id, "e_checks_pass_pause", "the flow without a condition is the gateway's default");
assert.equal(element("pause").eventDefinitions[0].timeDuration.body, "PT3S");
assert.equal(element("sign_off").$type, "bpmn:UserTask");
assert.equal(element("checks").$type, "bpmn:ServiceTask");
console.log("bpmn: conditions, default flows and timers are standard BPMN 2.0 in the export");

// 2. A queue: many jobs, each run exactly once by the desktop's worker. --------------------------
const tally = path.join(dir, "tally.txt");
fs.writeFileSync(tally, "");
const queue = await ok("POST", "/processes", {
  source: `
name: Queued work
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: work
    kind: bpmn:task
    name: Work
    run:
      dir: "\${dir}"
      env: { TALLY: "\${dir}/tally.txt" }
      command: |
        echo "$TG_ITEM_NAME" >> "$TALLY"
        echo "{\\"host\\": \\"$(hostname)\\"}" > "$TG_OUTPUT"
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: work }
  - { from: work, to: end }
`,
});
assert.deepEqual(queue.inputs, ["dir"]);
const many = [];
for (let n = 1; n <= 12; n++) many.push(await ok("POST", "/items", { process_id: queue.id, name: `unit-${n}`, variables: { dir } }));
await until("the queue to empty", async () => (await ok("GET", `/items?process_id=${queue.id}&status=completed`)).items.length === 12);
const lines = fs.readFileSync(tally, "utf8").trim().split("\n").sort();
assert.deepEqual(lines, many.map((i) => i.name).sort(), "every item ran exactly once");
for (const i of many) assert.equal((await item(i.id)).variables.work.worker, "desktop");
console.log("queue: 12 jobs, each run once by the desktop's own worker");

// A pool nobody serves: the jobs wait, and the status report says for whom.
const elsewhere = await ok("POST", "/processes", {
  source: `
name: Elsewhere
nodes:
  - { id: work, kind: "bpmn:task", name: Work, run: { pool: farm, command: "true" } }
`,
});
await ok("POST", "/items", { process_id: elsewhere.id, name: "unserved" });
const fleet = await ok("GET", "/workers");
const idle = fleet.pools.find((p) => p.pool === "farm");
assert.deepEqual([idle.queued, idle.running, idle.workers_online], [1, 0, 0]);
const waiting = (await ok("GET", "/reports/overview")).items.find((i) => i.name === "unserved");
assert.deepEqual([waiting.current[0].performer, waiting.current[0].job_status], ["worker", "queued"]);
console.log("pool: a job for a pool the desktop does not serve waits, and the report says so");

// 3. The desktop dies in the middle of a job, and is started again. --------------------------------
const slow = await ok("POST", "/processes", {
  source: `
name: Slow work
nodes:
  - { id: long, kind: "bpmn:task", name: Long, run: { command: "true" } }
`,
});
// The command is set the way the editor does it. It reads an item variable through the shell.
const edited = await ok("PATCH", `/processes/${slow.id}/nodes/long`, {
  run: { dir: "${dir}", command: 'echo $$ > "pid-$TG_ITEM_NAME-$TG_ATTEMPT.txt"; sleep "$TG_VAR_SECONDS"; echo finished' },
});
assert.equal(edited.node.run.dir, "${dir}");
const victim = await ok("POST", "/items", { process_id: slow.id, name: "victim", variables: { dir, seconds: 3 } });
await until("the job to start", async () => {
  const j = (await item(victim.id)).tracking.jobs.long;
  return j.status === "running" && fs.existsSync(path.join(dir, "pid-victim-1.txt")) && j;
});
const dead = await crash();
assert.equal((await fetch(`${base}/api/health`).catch(() => null))?.ok ?? false, false, "nothing answers while it is down");
await startAgain(dead);
const recovered = await until("the job to run again after the restart", async () => {
  const i = await item(victim.id);
  return i.status === "completed" && i;
}, 40000);
const job = recovered.tracking.jobs.long;
assert.deepEqual([job.worker, job.attempt, job.status], ["desktop", 2, "succeeded"], "the lost run was queued again and run again");
assert.equal(recovered.variables.long.ok, true);
const attempts = (await ok("GET", `/jobs/${job.id}`)).attempts.map((a) => a.status);
assert.deepEqual(attempts, ["lost", "completed"], "the first run is kept, as lost");
console.log("restart: the desktop was killed mid-job; started again, it found the run lost and ran the job again");

// 4. Cancelling a running job stops its command. ------------------------------------------------
const doomed = await ok("POST", "/items", { process_id: slow.id, name: "doomed", variables: { dir, seconds: 60 } });
const live = await until("the long job to start", async () => {
  const j = (await item(doomed.id)).tracking.jobs.long;
  return j.status === "running" && fs.existsSync(path.join(dir, "pid-doomed-1.txt")) && j;
});
const pid = Number(fs.readFileSync(path.join(dir, "pid-doomed-1.txt"), "utf8"));
assert.doesNotThrow(() => process.kill(pid, 0), "the command is running");
await ok("POST", `/jobs/${live.id}/cancel`, { actor: "pl" });
await until("the command to be stopped", async () => {
  try {
    process.kill(pid, 0);
    return false;
  } catch {
    return true;
  }
}, 15000);
let stopped = await item(doomed.id);
assert.equal(stopped.tracking.jobs.long.status, "cancelled");
assert.deepEqual(current(stopped), ["Long"], "the state stays open for a person");
// The person records that it did not pass, which is kept as the result.
stopped = await ok("POST", `/items/${doomed.id}/states/close`, { actor: "pl", variables: { long: { ok: false, manual: true } } });
assert.equal(stopped.status, "completed");
assert.equal(stopped.variables.long.ok, false);
console.log("cancel: the command was stopped; the state was closed by hand");

// 5. Local only, and only for whoever holds this run's token. ----------------------------------
const bare = { headers: { "x-no-auth": "1" } };
assert.equal((await call("GET", "/health", undefined, bare)).status, 200, "health answers anyone on this machine");
assert.equal((await call("GET", "/processes", undefined, bare)).status, 401);
assert.equal((await call("GET", "/processes", undefined, { headers: { authorization: "Bearer wrong" } })).status, 401);
assert.equal((await fetch(`${base}/mcp`, { method: "POST", headers: { "x-no-auth": "1", "content-type": "application/json" }, body: "{}" })).status, 401);
assert.equal((await call("POST", "/session", { token: "wrong" }, bare)).status, 401);
// The browser's way in: a one-time ticket, from whoever holds the token, exchanged for a cookie.
const { ticket } = await ok("POST", "/session/ticket");
const opened = await fetch(`${base}/api/session/open?ticket=${ticket}`, { redirect: "manual", headers: { "x-no-auth": "1" } });
assert.equal(opened.status, 303);
const cookie = opened.headers.get("set-cookie");
assert.match(cookie, /^tracegate_token=.*HttpOnly; SameSite=Strict/);
assert.equal((await call("GET", "/processes", undefined, { headers: { "x-no-auth": "1", cookie: cookie.split(";")[0] } })).status, 200);
const again = await fetch(`${base}/api/session/open?ticket=${ticket}`, { redirect: "manual", headers: { "x-no-auth": "1" } });
assert.notEqual(again.status, 303, "a ticket signs in once");
// The workers' own operations are not offered to anyone else.
const claim = await call("POST", "/jobs/claim", { worker: "intruder" });
assert.ok([404, 405].includes(claim.status), `job_claim is not served: ${claim.status}`);
const { tools } = await fetch(`${base}/mcp`, {
  method: "POST",
  headers: { "content-type": "application/json", accept: "application/json, text/event-stream" },
  body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list", params: {} }),
}).then(async (r) => {
  const text = await r.text();
  const data = text.startsWith("{") ? text : text.split("\n").find((l) => l.startsWith("data:"))?.slice(5);
  return JSON.parse(data).result ?? { tools: null };
}).catch(() => ({ tools: null }));
if (tools) assert.ok(!tools.some((t) => t.name.startsWith("job_claim")), "MCP does not offer job_claim");
// Not on the network, and not twice on one workspace.
const refusedStart = spawnSync(bin, ["--data-dir", path.join(dir, "open"), "--addr", "0.0.0.0:1", "--no-open"], { encoding: "utf8" });
assert.notEqual(refusedStart.status, 0);
assert.match(refusedStart.stderr, /not a loopback address/);
const second = spawnSync(bin, JSON.parse(process.env.E2E_DESKTOP_ARGS), { encoding: "utf8", timeout: 20000 });
assert.equal(second.status, 0, second.stderr);
assert.match(second.stderr, /already runs this workspace/);
console.log("access: loopback only, one desktop per workspace, the token or a one-time sign-in, no worker operations outside");

console.log("exec: ok");
