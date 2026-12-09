// BPMN elements beyond tasks and gates, over REST, with the server's built-in worker running real
// commands and the engine's clock firing real timers. Expects `--seed --workers 1`.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dir = fs.realpathSync(process.env.E2E_DIR ?? ".");

async function call(method, route, body) {
  const response = await fetch(`${base}/api${route}`, {
    method,
    headers: body === undefined ? {} : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: response.status, body: await response.json() };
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
const item = (id) => ok("GET", `/items/${id}`);
const current = (i) => i.tracking.current.map((v) => v.node_name).sort();
const alive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

// 1. The seeded example: script task, multi-instance, sub-process, boundary events. ----------------
const { templates } = await ok("GET", "/templates");
const template = templates.find((t) => t.name.startsWith("Module checks"));
const modules = await ok("POST", `/templates/${template.id}/processes`, { name: "Module checks of the solver" });
assert.deepEqual(modules.warnings, []);
assert.equal(modules.resolved.package.performer, "steps");
const frame = modules.graph.nodes.find((n) => n.id === "package");
const inner = modules.graph.nodes.find((n) => n.id === "archive");
assert.ok(
  inner.position.x > frame.position.x && inner.position.x + 130 < frame.position.x + frame.size.width,
  "the layout put the inner step inside the frame of its sub-process",
);
const release = await ok("POST", "/items", { process_id: modules.id, name: "release-7" });
const withdrawn = await ok("POST", "/items", { process_id: modules.id, name: "release-8" });
const waiting = await until("the manual action", async () => {
  const i = await item(release.id);
  return current(i).join() === "Approve release" && i;
});
assert.deepEqual(waiting.variables.modules, ["io", "mesh", "solver"], "the script task set the list");
assert.deepEqual(waiting.variables.test.results.map((r) => [r.module, r.ok]), [["io", true], ["mesh", true], ["solver", true]]);
assert.equal(waiting.tracking.rework_count, 1, "mesh failed in the first round, so all three ran again");
assert.equal(waiting.variables.checksum.sha, "0000example", "the sub-process ran its inner steps");
assert.equal(waiting.tracking.actions[0].boundaries.length, 2);
const history = await ok("GET", `/items/${release.id}/history`);
assert.equal(history.jobs.filter((j) => j.node_id === "test").length, 6, "two rounds of three runs");
assert.ok(history.events.some((e) => e.text.includes("(run 2 of 3)")));

// The reminder fires by itself after 10 seconds and does not take the approval away.
const reminded = await until("the reminder", async () => {
  const i = await item(release.id);
  return i.variables.reminded === true && i;
}, 20000);
assert.deepEqual(current(reminded), ["Approve release"]);
assert.equal((await ok("POST", `/items/${release.id}/states/close`, { actor: "pl" })).status, "completed");

// A message addressed to the other release by its key withdraws it: the approval is interrupted.
assert.equal((await ok("POST", "/messages", { name: "withdrawn" })).delivered, false, "without the key it is for nobody");
const sent = await ok("POST", "/messages", { name: "withdrawn", key: "release-8", actor: "pl" });
assert.equal(sent.received_by.item_name, "release-8");
const gone = await item(withdrawn.id);
assert.equal(gone.status, "completed");
assert.equal(gone.tracking.nodes.approve.interrupted, 1);
console.log("example: script task, multi-instance with rework, sub-process, boundary timer and boundary message");

// 2. An interrupting boundary timer stops a command that is really running. ------------------------
const guarded = await ok("POST", "/processes", {
  source: `
name: Guarded command
nodes:
  - { id: long, kind: "bpmn:task", name: Long run, run: { dir: "\${dir}", command: 'echo $$ > pid-guarded.txt; sleep 60' } }
  - { id: limit, kind: "bpmn:boundaryEvent", name: After 2 s, attached_to: long, data: { event_type: timer, duration: 2s } }
  - { id: give_up, kind: "bpmn:task", name: Give up }
  - { id: go_on, kind: "bpmn:task", name: Go on }
edges:
  - { from: long, to: go_on }
  - { from: limit, to: give_up }
`,
});
assert.deepEqual(guarded.warnings, []);
const run = await ok("POST", "/items", { process_id: guarded.id, name: "slow one", variables: { dir } });
const pidFile = path.join(dir, "pid-guarded.txt");
await until("the command to start", () => fs.existsSync(pidFile) && fs.readFileSync(pidFile, "utf8").trim() !== "");
const pid = Number(fs.readFileSync(pidFile, "utf8"));
assert.ok(alive(pid), "the command is running");
const interrupted = await until("the boundary timer", async () => {
  const i = await item(run.id);
  return current(i).join() === "Give up" && i;
}, 15000);
assert.equal(interrupted.tracking.jobs.long.status, "cancelled");
assert.equal(interrupted.tracking.nodes.long.interrupted, 1);
await until("the command to be stopped on the worker", () => !alive(pid), 15000);
console.log("boundary timer: the action was interrupted after 2 s and its command stopped on the worker");

// 3. A call activity per element: child items in another process, run by the worker. ---------------
const unit = await ok("POST", "/processes", {
  source: `
name: Port one unit
nodes:
  - { id: translate, kind: "bpmn:task", name: Translate, run: { command: 'echo "{\\"unit\\": \\"$TG_VAR_UNIT\\", \\"lines\\": 10}" > "$TG_OUTPUT"; test "$TG_VAR_UNIT" != legacy', allow_failure: true } }
  - { id: fine, kind: "bpmn:exclusiveGateway", name: "Translated?" }
  - { id: done, kind: "bpmn:endEvent", name: Ported }
  - { id: stuck, kind: "bpmn:endEvent", name: Cannot be ported, data: { event_type: error, error: UNPORTABLE } }
edges:
  - { from: translate, to: fine }
  - { from: fine, to: done, name: "yes", condition: translate.ok }
  - { from: fine, to: stuck, name: "no" }
`,
});
const whole = await ok("POST", "/processes", {
  source: `
name: Port every unit
nodes:
  - { id: each, kind: "bpmn:callActivity", name: Port unit, data: { called_process: Port one unit, multi_instance: { collection: units, element: unit } } }
  - { id: review, kind: "bpmn:task", name: Review }
edges:
  - { from: each, to: review }
`,
});
assert.equal(whole.resolved.each.performer, "process");
const codebase = await ok("POST", "/items", { process_id: whole.id, name: "hydro", variables: { units: ["core", "io", "mesh"] } });
const ported = await until("the children to finish", async () => {
  const i = await item(codebase.id);
  return current(i).join() === "Review" && i;
});
assert.deepEqual(ported.tracking.children.map((c) => [c.name, c.status, c.outcome]), [
  ["hydro / Port unit #1", "completed", ""],
  ["hydro / Port unit #2", "completed", ""],
  ["hydro / Port unit #3", "completed", ""],
]);
assert.deepEqual(ported.variables.each.results.map((r) => r.variables.translate.unit), ["core", "io", "mesh"]);
assert.equal(ported.variables.each.ok, true);
const child = await item(ported.tracking.children[1].item_id);
assert.equal(child.parent.name, "hydro");
assert.equal(child.process.id, unit.id);
// One unit cannot be ported: its child item ends in an error nothing in the parent catches, and the parent says so.
const legacy = await ok("POST", "/items", { process_id: whole.id, name: "old", variables: { units: ["legacy"] } });
const stuck = await until("the error to arrive", async () => {
  const i = await item(legacy.id);
  return i.tracking.problems.length > 0 && i;
});
assert.match(stuck.tracking.problems[0], /ended with error 'UNPORTABLE', which nothing here catches/);
assert.equal(stuck.tracking.children[0].outcome, "error:UNPORTABLE");
const overview = await ok("GET", "/reports/overview");
const row = overview.items.find((r) => r.name === "old / Port unit #1");
assert.deepEqual([row.outcome, row.parent_name], ["error:UNPORTABLE", "old"]);
console.log("call activity: three child items ran in another process; an uncaught error is reported on the parent");

// 4. Signals reach everybody; an event-based gate takes whichever comes first. ----------------------
const gate = await ok("POST", "/processes", {
  source: `
name: Wait for the freeze
nodes:
  - { id: wait, kind: "bpmn:eventBasedGateway", name: Freeze or timeout }
  - { id: frozen, kind: "bpmn:intermediateEvent", name: Code freeze, data: { event_type: signal, signal: code-freeze } }
  - { id: late, kind: "bpmn:intermediateEvent", name: Three seconds, data: { event_type: timer, duration: 3s } }
  - { id: cut, kind: "bpmn:task", name: Cut release }
  - { id: ask, kind: "bpmn:task", name: Ask around }
edges:
  - { from: wait, to: frozen }
  - { from: wait, to: late }
  - { from: frozen, to: cut }
  - { from: late, to: ask }
`,
});
const early = [await ok("POST", "/items", { process_id: gate.id, name: "team a" }), await ok("POST", "/items", { process_id: gate.id, name: "team b" })];
const signal = await ok("POST", "/signals", { name: "code-freeze" });
assert.equal(signal.received_by.length, 2, "a signal goes to everyone who waits for it");
for (const i of early) assert.deepEqual(current(await item(i.id)), ["Cut release"]);
const lateItem = await ok("POST", "/items", { process_id: gate.id, name: "team c" });
await until("the timer to win", async () => current(await item(lateItem.id)).join() === "Ask around", 10000);
assert.equal((await ok("POST", "/signals", { name: "code-freeze" })).received_by.length, 0, "the losing event no longer listens");
console.log("signal and event-based gate: ok");
console.log("elements: ok");
