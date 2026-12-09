// The elements that complete the engine, over REST, with the server's built-in worker running real
// commands and scripts and the engine's clock firing real timers. Expects `--seed --workers 1`.
import assert from "node:assert/strict";
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";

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
const inside = (i) => i.tracking.inside.map((v) => v.node_name).sort();
const close = (id, node_id, more = {}) => ok("POST", `/items/${id}/states/close`, { node_id, actor: "pl", ...more });
const reach = (id, names, ms) =>
  until(`'${names}'`, async () => {
    const i = await item(id);
    return current(i).join() === names && i;
  }, ms);

// 1. The seeded example: script, decision table, ad-hoc sub-process, complex gate, transaction,
//    event sub-processes. ---------------------------------------------------------------------------
const { templates } = await ok("GET", "/templates");
const template = templates.find((t) => t.name.startsWith("Change review"));
const review = await ok("POST", `/templates/${template.id}/processes`, { name: "Change review of the solver" });
assert.deepEqual(review.warnings, []);
assert.deepEqual(
  ["measure", "route", "investigate", "apply", "enough"].map((n) => review.resolved[n].performer),
  ["worker", "engine", "steps", "steps", "engine"],
);
for (const sub of ["investigate", "apply", "on_withdrawn", "on_nudge"]) {
  const frame = review.graph.nodes.find((n) => n.id === sub);
  for (const inner of review.graph.nodes.filter((n) => n.parent === sub && !n.attached_to)) {
    assert.ok(
      inner.position.x >= frame.position.x && inner.position.y >= frame.position.y && inner.position.x < frame.position.x + frame.size.width,
      `the layout put '${inner.id}' inside the frame of '${sub}'`,
    );
  }
}

const deep = await ok("POST", "/items", { process_id: review.id, name: "solver-refactor" });
const open = await until("the ad-hoc sub-process", async () => {
  const i = await item(deep.id);
  return inside(i).join() === "Investigate" && i;
});
assert.deepEqual([open.variables.lines, open.variables.touches_solver], [600, true], "the sh script ran on the worker and reported");
assert.deepEqual(open.variables.route, { lane: "deep", approvals: 2, matched: 1, rule: 1 });
assert.deepEqual(current(open), [], "nothing in an ad-hoc sub-process starts by itself");
const card = open.tracking.actions.find((a) => a.node_id === "investigate");
assert.deepEqual(card.steps.map((s) => s.name), ["Read the diff", "Run reference cases", "Ask the author"]);
// The nudge timer is listed only until its cycle is used up, so only the message is asserted here.
const listed = open.tracking.event_subs.map((e) => [e.name, e.event_type, e.interrupting]);
assert.deepEqual(listed[0], ["Withdrawn", "message", true]);
await ok("POST", `/items/${deep.id}/steps/start`, { step: "run_cases", actor: "pl" });
await until("the step's command", async () => (await item(deep.id)).variables.run_cases?.cases === 12);
await ok("POST", `/items/${deep.id}/steps/start`, { step: "Read the diff", actor: "pl" });
await ok("POST", `/items/${deep.id}/steps/start`, { step: "ask_author", actor: "pl" });
const asked = await close(deep.id, "read_diff", { variables: { investigated: true } });
assert.deepEqual(current(asked), ["Review (interfaces)", "Review (numerics)", "Review (performance)"]);
assert.equal(asked.tracking.nodes.ask_author.interrupted, 1, "the completion condition cancelled the step still open");
await close(deep.id, "review_a");
await close(deep.id, "review_c");
// Two of three: the transaction runs on the worker while the third review is still open.
const applied = await until("the transaction", async () => {
  const i = await item(deep.id);
  return i.variables.verify?.ok === true && current(i).join() === "Review (performance)" && i;
});
assert.equal(applied.tracking.nodes.apply.interrupted, 0);
// The event sub-process that does not interrupt fired on its 5 s cycle meanwhile.
const nudged = await until("the nudge", async () => {
  const i = await item(deep.id);
  return i.variables.nudged === true && i;
}, 20000);
assert.ok(nudged.tracking.nodes.n_count.visits >= 1);
const merged = await close(deep.id, "review_b");
assert.equal(merged.status, "completed");
assert.equal(merged.tracking.nodes.ready.visits, 1, "the third review was absorbed by the complex gate");
assert.deepEqual(merged.tracking.event_subs, [], "a completed item listens for nothing");

// A change that breaks verification: the transaction is cancelled and its patch reverted.
const broken = await ok("POST", "/items", { process_id: review.id, name: "typo", variables: { breaks: true } });
const told = await reach(broken.id, "Tell the author");
assert.equal(told.variables.route.lane, "light");
assert.deepEqual([told.variables.verify.ok, told.tracking.nodes.apply.interrupted], [false, 1]);
const jobs = (await ok("GET", `/items/${broken.id}/history`)).jobs;
assert.deepEqual(
  jobs.filter((j) => j.kind === "command").map((j) => [j.node_id, j.status]),
  [["measure", "succeeded"], ["patch", "succeeded"], ["verify", "succeeded"], ["revert", "succeeded"]],
);

// A change that is withdrawn: the message starts the event sub-process, which takes the item over.
const gone = await ok("POST", "/items", { process_id: review.id, name: "solver-rewrite" });
await until("the ad-hoc sub-process", async () => inside(await item(gone.id)).join() === "Investigate");
const sent = await ok("POST", "/messages", { name: "withdrawn", key: "solver-rewrite", actor: "pl" });
assert.equal(sent.received_by.item_name, "solver-rewrite");
const withdrawn = await item(gone.id);
assert.deepEqual([withdrawn.status, withdrawn.variables.withdrawn, withdrawn.tracking.nodes.investigate.interrupted], ["completed", true, 1]);
console.log("example: script, decision table, ad-hoc sub-process, complex gate, transaction and event sub-processes");

// 2. A script task in JavaScript: the worker runs it with node. ------------------------------------
const scripted = await ok("POST", "/processes", {
  source: `
name: Scripted
nodes:
  - id: count
    kind: "bpmn:task"
    name: Count words
    data:
      task_type: script
      script_format: javascript
      script: |
        const fs = require("fs");
        const v = JSON.parse(fs.readFileSync(process.env.TG_VARIABLES, "utf8"));
        fs.writeFileSync(process.env.TG_OUTPUT, JSON.stringify({ words: v.text.split(" ").length, shout: v.text.toUpperCase() }));
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: count, to: done }
`,
});
assert.deepEqual(scripted.warnings, []);
const text = await ok("POST", "/items", { process_id: scripted.id, name: "a text", variables: { text: "map a process" } });
const counted = await reach(text.id, "Done");
assert.deepEqual([counted.variables.words, counted.variables.shout, counted.variables.count.ok], [3, "MAP A PROCESS", true]);
console.log("script task: a JavaScript script ran on the worker and set variables");

// 3. A timer start event creates items by itself; a conditional start takes offered variables. ------
const nightly = await ok("POST", "/processes", {
  source: `
name: Every second
nodes:
  - { id: tick, kind: "bpmn:startEvent", name: Tick, data: { event_type: timer, cycle: R2/PT1S } }
  - { id: look, kind: "bpmn:task", name: Look }
edges:
  - { from: tick, to: look }
`,
});
assert.deepEqual(nightly.warnings, []);
const made = () => ok("GET", `/items?process_id=${nightly.id}`).then((r) => r.items);
await until("two items", async () => (await made()).length === 2, 10000);
await sleep(2500);
const ticks = await made();
assert.equal(ticks.length, 2, "R2: two items and no more");
assert.ok(ticks.every((i) => i.name.startsWith("Every second 20") && i.status === "in_progress"));

const alarm = await ok("POST", "/processes", {
  source: `
name: Heat alarm
nodes:
  - { id: hot, kind: "bpmn:startEvent", name: Too hot, data: { event_type: conditional, condition: "temperature > 30" } }
  - { id: cool, kind: "bpmn:task", name: Cool down }
edges:
  - { from: hot, to: cool }
`,
});
assert.deepEqual((await ok("POST", "/conditions", { variables: { temperature: 12 } })).started, []);
const started = await ok("POST", "/conditions", { variables: { temperature: 41 }, item_name: "room 4" });
assert.deepEqual(started.started.map((s) => [s.process_id, s.item_name]), [[alarm.id, "room 4"]]);
console.log("start events: a timer created two items by itself; a condition started one");

// 4. A message nobody waits for is kept for as long as its sender asks. ----------------------------
const waiter = await ok("POST", "/processes", {
  source: `
name: Late listener
nodes:
  - { id: prep, kind: "bpmn:task", name: Prepare }
  - { id: go, kind: "bpmn:intermediateEvent", name: Go, data: { event_type: message, message: go-ahead } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: prep, to: go }
  - { from: go, to: after }
`,
});
const early = await ok("POST", "/messages", { name: "go-ahead", ttl: "PT1M", variables: { by: "pl" } });
assert.deepEqual([early.delivered, early.kept], [false, true]);
const listener = await ok("POST", "/items", { process_id: waiter.id, name: "late" });
const after = await close(listener.id, "prep");
assert.deepEqual([current(after), after.variables.by], [["After"], "pl"]);
console.log("kept message: delivered to the state that came to wait for it");
console.log("full: ok");
