// The execution engine with real workers and real commands:
//   node exec.mjs <path to the tracegate binary>
// Expects the server at TRACEGATE_URL to run with `--seed --workers 1` (the built-in worker
// serves the pool "default"). Starts two more workers as separate processes for the pool
// "farm", the way a second machine or a VM would run them, and a second server with a token.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import dns from "node:dns/promises";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { BpmnModdle } from "bpmn-moddle";
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dir = fs.realpathSync(process.env.E2E_DIR ?? ".");
const [bin] = process.argv.slice(2);

async function call(method, route, body, { server = base, headers = {} } = {}) {
  const response = await fetch(`${server}/api${route}`, {
    method,
    headers: body === undefined ? headers : { "content-type": "application/json", ...headers },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: response.status, body: await response.json(), headers: response.headers };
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
const children = [];
function start(name, args, env = {}) {
  const log = fs.openSync(path.join(dir, `${name}.log`), "w");
  const child = spawn(bin, args, { stdio: ["ignore", log, log], env: { ...process.env, ...env } });
  children.push(child);
  return child;
}
process.on("exit", () => children.forEach((c) => c.kill("SIGKILL")));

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
assert.equal(resting.variables.checks.worker, "server");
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

// 2. A farm: two worker processes on one queue. ---------------------------------------------------
const tally = path.join(dir, "tally.txt");
fs.writeFileSync(tally, "");
const farm = await ok("POST", "/processes", {
  source: `
name: Farm work
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: work
    kind: bpmn:task
    name: Work
    run:
      pool: farm
      dir: "\${dir}"
      env: { TALLY: "\${dir}/tally.txt" }
      command: |
        echo "$TG_ITEM_NAME" >> "$TALLY"
        sleep 0.3
        echo "{\\"host\\": \\"$(hostname)\\"}" > "$TG_OUTPUT"
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: work }
  - { from: work, to: end }
`,
});
assert.deepEqual(farm.inputs, ["dir"]);
const many = [];
for (let n = 1; n <= 12; n++) many.push(await ok("POST", "/items", { process_id: farm.id, name: `unit-${n}`, variables: { dir } }));
// Nobody serves the pool yet: the jobs wait, and the status report says for whom.
let fleet = await ok("GET", "/workers");
const idle = fleet.pools.find((p) => p.pool === "farm");
assert.deepEqual([idle.queued, idle.running, idle.workers_online], [12, 0, 0]);
const waiting = (await ok("GET", "/reports/overview")).items.find((i) => i.name === "unit-1");
assert.deepEqual([waiting.current[0].performer, waiting.current[0].job_status], ["worker", "queued"]);

const worker = (name, extra = []) =>
  start(name, ["worker", "--server", base, "--pool", "farm", "--name", name, "--poll-seconds", "0.2", "--lease-seconds", "2", "--workdir", path.join(dir, name), ...extra]);
const vms = { "vm-1": worker("vm-1"), "vm-2": worker("vm-2") };
await until("the farm to finish", async () => (await ok("GET", `/items?process_id=${farm.id}&status=completed`)).items.length === 12);
const lines = fs.readFileSync(tally, "utf8").trim().split("\n").sort();
assert.deepEqual(lines, many.map((i) => i.name).sort(), "every item ran exactly once");
const ranOn = {};
for (const i of many) {
  const w = (await item(i.id)).variables.work.worker;
  ranOn[w] = (ranOn[w] ?? 0) + 1;
}
assert.deepEqual(Object.keys(ranOn).sort(), ["vm-1", "vm-2"], `both workers took part: ${JSON.stringify(ranOn)}`);
fleet = await ok("GET", "/workers");
assert.equal(fleet.pools.find((p) => p.pool === "farm").workers_online, 2);
console.log("farm: 12 jobs, each run once, shared by two worker processes over HTTP", ranOn);

// 3. A worker dies in the middle of a job. --------------------------------------------------------
const slow = await ok("POST", "/processes", {
  source: `
name: Slow work
nodes:
  - { id: long, kind: "bpmn:task", name: Long, run: { command: "true" } }
`,
});
// The command is set the way the editor does it. It reads an item variable through the shell.
const edited = await ok("PATCH", `/processes/${slow.id}/nodes/long`, {
  run: { pool: "farm", dir: "${dir}", command: 'echo $$ > "pid-$TG_ITEM_NAME-$TG_ATTEMPT.txt"; sleep "$TG_VAR_SECONDS"; echo finished' },
});
assert.equal(edited.node.run.pool, "farm");
const victim = await ok("POST", "/items", { process_id: slow.id, name: "victim", variables: { dir, seconds: 3 } });
const running = await until("the job to start", async () => {
  const j = (await item(victim.id)).tracking.jobs.long;
  return j.status === "running" && j;
});
vms[running.worker].kill("SIGKILL");
const survivor = running.worker === "vm-1" ? "vm-2" : "vm-1";
const recovered = await until("the other worker to finish the job", async () => {
  const i = await item(victim.id);
  return i.status === "completed" && i;
}, 40000);
const job = recovered.tracking.jobs.long;
assert.deepEqual([job.worker, job.attempt, job.status], [survivor, 2, "succeeded"], "the lease ran out and the job went to the other worker");
assert.equal(recovered.variables.long.ok, true);
console.log(`lost worker: ${running.worker} was killed mid-job; ${survivor} ran it again and finished`);

// 4. Cancelling a running job stops its command on the worker. ------------------------------------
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
console.log("cancel: the command was stopped on the worker; the state was closed by hand");

// 5. A server other machines can reach: access token for API, MCP, UI session and workers. --------
const refusedStart = spawnSync(bin, ["--data-dir", path.join(dir, "open"), "serve", "--addr", "0.0.0.0:1", "--workers", "1"], { encoding: "utf8" });
assert.notEqual(refusedStart.status, 0);
assert.match(refusedStart.stderr, /needs --token/, "a reachable server does not run commands without a token");

const port = Number(new URL(base).port) + 1;
const secured = `http://127.0.0.1:${port}`;
const token = "s3cret-token";
start("secured", ["--data-dir", path.join(dir, "secured"), "serve", "--addr", `127.0.0.1:${port}`, "--seed"], { TRACEGATE_TOKEN: token });
await until("the secured server", async () => (await fetch(`${secured}/api/health`).catch(() => null))?.ok);
const auth = { server: secured, headers: { authorization: `Bearer ${token}` } };
assert.equal((await call("GET", "/health", undefined, { server: secured })).body.token_required, true);
assert.equal((await call("GET", "/processes", undefined, { server: secured })).status, 401);
assert.equal((await call("GET", "/processes", undefined, { server: secured, headers: { authorization: "Bearer wrong" } })).status, 401);
assert.equal((await call("POST", "/jobs/claim", { worker: "intruder" }, { server: secured })).status, 401);
assert.equal((await fetch(`${secured}/mcp`, { method: "POST", headers: { "content-type": "application/json" }, body: "{}" })).status, 401);
assert.equal((await call("POST", "/session", { token: "wrong" }, { server: secured })).status, 401);
const session = await call("POST", "/session", { token }, { server: secured });
const cookie = session.headers.get("set-cookie");
assert.match(cookie, /^tracegate_token=.*HttpOnly; SameSite=Strict/);
assert.equal((await call("GET", "/processes", undefined, { server: secured, headers: { cookie: cookie.split(";")[0] } })).status, 200);

const theirs = (await ok("GET", "/templates", undefined, auth)).templates.find((t) => t.name.startsWith("Automated checks"));
const remote = await ok("POST", `/templates/${theirs.id}/processes`, { name: "Remote" }, auth);
const far = await ok("POST", "/items", { process_id: remote.id, name: "far-away" }, auth);
start("vm-token", ["worker", "--server", secured, "--name", "vm-token", "--poll-seconds", "0.2", "--workdir", path.join(dir, "vm-token")], { TRACEGATE_TOKEN: token });
const farDone = await until("the remote worker to reach the manual action", async () => {
  const i = await item(far.id, auth);
  return current(i).includes("Sign-off") && i;
}, 40000);
assert.equal(farDone.variables.checks.worker, "vm-token");
console.log("token: API, MCP and workers are refused without it; a worker with it ran the example");

// The same rule from the worker's side: it takes no jobs from a server on another machine that asks
// for no token. Tried through this machine's host name, when that resolves to a loopback address
// other than localhost (so nothing is opened to the network for the test).
const host = os.hostname();
const resolved = await dns.lookup(host, { family: 4 }).catch(() => null);
if (resolved?.address.startsWith("127.")) {
  const open = `http://${host}:${port + 1}`;
  start("open-server", ["--data-dir", path.join(dir, "open-server"), "serve", "--addr", `${resolved.address}:${port + 1}`, "--allowed-host", host]);
  await until("the open server", async () => (await fetch(`${open}/api/health`).catch(() => null))?.ok);
  const refusedWorker = spawnSync(bin, ["worker", "--server", open, "--workdir", path.join(dir, "refused")], { encoding: "utf8", timeout: 20000 });
  assert.notEqual(refusedWorker.status, 0);
  assert.match(refusedWorker.stderr, /asks for no access token/, refusedWorker.stderr);
  console.log("open server: a worker refuses to take jobs from a server on another host that has no token");
} else {
  console.log(`open server: not checked here (${host} does not resolve to a loopback address)`);
}

children.forEach((c) => c.kill("SIGTERM"));
await sleep(300);
assert.deepEqual(fs.readdirSync(path.join(dir, survivor)), [], "workers remove their scratch directories");
console.log("exec: ok");
