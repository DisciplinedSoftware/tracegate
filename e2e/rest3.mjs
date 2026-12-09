// What a state decides for itself, over REST, with the server's built-in worker and the engine's
// clock: loop, completion and event conditions in a scripting language evaluated by a real
// interpreter (node, python3, and groovy when the machine has it), a parallel start that waits for
// all of its events, a conditional start the engine looks at by itself, a sub-process with
// variables of its own, and the cron words for working days. Expects `--seed --workers 1`.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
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
const close = (id, node_id, more = {}) => ok("POST", `/items/${id}/states/close`, { node_id, actor: "pl", ...more });
const set = (id, variables) => ok("PATCH", `/items/${id}`, { variables });
const reach = (id, names, ms) =>
  until(`'${names}'`, async () => {
    const i = await item(id);
    return current(i).join() === names && i;
  }, ms);
const make = async (source) => {
  const p = await ok("POST", "/processes", { source });
  assert.deepEqual(p.warnings, [], p.name);
  return p;
};
const register = (p, name, variables = {}) => ok("POST", "/items", { process_id: p.id, name, variables });
const items = (p) => ok("GET", `/items?process_id=${p.id}`).then((r) => r.items);
const asks = async (id, node) => {
  const { jobs } = await ok("GET", `/jobs?item_id=${id}`);
  return jobs.filter((j) => j.node_id === node && j.spec?.asks);
};

// 1. A loop, a completion and an event ask node and python3. ---------------------------------------
const quotes = await make(`
name: Quotes by script
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: polish
    kind: "bpmn:task"
    name: Polish
    data: { loop: { condition: "shine < 3 && !execution.hasVariable('enough')", language: javascript } }
  - id: ask
    kind: "bpmn:task"
    name: Ask supplier
    data:
      multi_instance:
        collection: suppliers
        element: supplier
        completion_condition: "instances['completed'] >= 2 and len(suppliers) == 3"
        completion_language: python
  - id: enough
    kind: "bpmn:intermediateEvent"
    name: Enough stock
    data: { event_type: conditional, condition: "stock >= 10", language: python }
  - { id: sell, kind: "bpmn:task", name: Sell }
  - id: hot
    kind: "bpmn:boundaryEvent"
    name: Too hot
    attached_to: sell
    data: { event_type: conditional, condition: "temperature > 30", language: javascript, interrupting: false }
  - { id: cool, kind: "bpmn:task", name: Cool down }
edges:
  - { from: start, to: polish }
  - { from: polish, to: ask }
  - { from: ask, to: enough }
  - { from: enough, to: sell }
  - { from: hot, to: cool }
`);
const q = await register(quotes, "q", { shine: 0, suppliers: ["a", "b", "c"], stock: 2, temperature: 20 });
await close(q.id, "polish", { variables: { shine: 1 } });
await until("node's answer", async () => (await asks(q.id, "polish")).some((j) => j.status === "succeeded"));
const second = await reach(q.id, "Polish");
assert.equal(second.tracking.current[0].meta.locals.loop_index, 1, "the loop went round: node said it should");
assert.equal(second.variables.loop, undefined, "the answer is no variable of the item");
await close(q.id, "polish", { variables: { shine: 3 } });
await reach(q.id, "Ask supplier,Ask supplier,Ask supplier");
assert.equal((await asks(q.id, "polish")).length, 2, "asked once after each run");
await close(q.id, "ask");
await until("the first answer", async () => (await asks(q.id, "ask")).some((j) => j.status === "succeeded"));
assert.deepEqual(current(await item(q.id)), ["Ask supplier", "Ask supplier"], "one answer is not enough");
await close(q.id, "ask");
const waiting = await reach(q.id, "Enough stock");
assert.equal(waiting.variables.ask.count, 2, "python3 said two answers are enough: the third was cancelled");
await until("the event's first look", async () => (await asks(q.id, "enough")).some((j) => j.status === "succeeded"));
assert.deepEqual(current(await item(q.id)), ["Enough stock"]);
await set(q.id, { stock: 12 });
await reach(q.id, "Sell");
await set(q.id, { temperature: 35 });
await reach(q.id, "Cool down,Sell");
const scripts = [...(await asks(q.id, "polish")), ...(await asks(q.id, "ask")), ...(await asks(q.id, "enough")), ...(await asks(q.id, "hot"))];
assert.ok(scripts.every((j) => j.status === "succeeded"), JSON.stringify(scripts.map((j) => [j.node_id, j.status])));
assert.deepEqual([...new Set(scripts.map((j) => j.spec.command.split(" ")[0]))].sort(), ["node", "python3"]);
console.log(`own conditions: node and python3 answered ${scripts.length} times for a loop, a completion, an event and a boundary event`);

// 2. The same in Groovy, when the machine has it. --------------------------------------------------
const groovy = spawnSync("groovy", ["--version"], { encoding: "utf8" });
if (groovy.status === 0) {
  const g = await make(`
name: Groovy decides
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: size, kind: "bpmn:exclusiveGateway", name: How big? }
  - { id: big, kind: "bpmn:task", name: Big, data: { loop: { condition: "tries < 2", language: groovy } } }
  - { id: small, kind: "bpmn:task", name: Small }
  - { id: odd, kind: "bpmn:task", name: Odd }
  - id: each
    kind: "bpmn:task"
    name: Each line
    data: { multi_instance: { collection: "order.lines", element: line, sequential: true, completion_condition: "instances.completed >= 2", completion_language: groovy } }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: size }
  - { name: big, from: size, to: big, condition: "order.lines.findAll { it.qty > 2 }.size() >= 2 && text.startsWith('rush')", data: { language: groovy } }
  - { name: small, from: size, to: small, condition: "execution.getVariable('order').lines.size() == 1", data: { language: groovy } }
  - { name: odd, from: size, to: odd }
  - { from: big, to: each }
  - { from: each, to: done }
`);
  const order = (lines) => ({ lines: lines.map((qty) => ({ qty })) });
  const a = await register(g, "a", { order: order([3, 5, 1]), text: "rush it", tries: 0 });
  await reach(a.id, "Big", 90000);
  const b = await register(g, "b", { order: order([9]), text: "calm" });
  await reach(b.id, "Small", 90000);
  const c = await register(g, "c", { order: order([1, 1]), text: "calm" });
  await reach(c.id, "Odd", 90000);
  await close(a.id, "big", { variables: { tries: 1 } });
  await until("the second run of Big", async () => (await item(a.id)).tracking.current[0]?.meta?.locals?.loop_index === 1, 90000);
  await close(a.id, "big", { variables: { tries: 2 } });
  await reach(a.id, "Each line", 90000);
  await close(a.id, "each");
  await until("the answer after the first line", async () => (await asks(a.id, "each")).some((j) => j.status === "succeeded"), 90000);
  await reach(a.id, "Each line", 90000);
  await close(a.id, "each");
  const end = await reach(a.id, "Done", 90000);
  assert.equal(end.variables.each.count, 2, "the third line was not gone through");
  const { jobs } = await ok("GET", `/jobs?item_id=${a.id}`);
  const ran = jobs.filter((j) => j.spec?.conditions);
  assert.ok(ran.length >= 5 && ran.every((j) => j.status === "succeeded" && j.spec.command.startsWith("groovy ")), JSON.stringify(ran.map((j) => [j.node_id, j.status])));
  console.log(`groovy: ${groovy.stdout.trim().split("\n")[0]} evaluated a gate, a loop and a completion condition on the worker`);
} else {
  console.log("groovy: SKIPPED, there is no groovy on this machine (put it on the PATH to have its conditions evaluated here)");
}

// 3. A parallel start waits for all of its events, per key. ----------------------------------------
const both = await make(`
name: Order and payment (rest3)
nodes:
  - id: begin
    kind: "bpmn:startEvent"
    name: Both
    data:
      parallel: true
      events:
        - { event_type: message, message: r3-order }
        - { event_type: message, message: r3-payment }
  - { id: ship, kind: "bpmn:task", name: Ship }
edges:
  - { from: begin, to: ship }
`);
const ordered = await ok("POST", "/messages", { name: "r3-order", key: "A", variables: { what: "tea" } });
assert.deepEqual([ordered.started, ordered.remembered.map((r) => [r.arrived, r.of]), ordered.kept], [[], [[1, 2]], false]);
await ok("POST", "/messages", { name: "r3-payment", key: "B", variables: { paid: 5 } });
assert.equal((await items(both)).length, 0, "an order for A and a payment for B start nothing");
const listed = await ok("GET", `/subscriptions?process_id=${both.id}`);
assert.deepEqual(listed.starts.map((s) => `${s.part}/${s.key}`).sort(), ["begin#0/A", "begin#1/B"]);
const paid = await ok("POST", "/messages", { name: "r3-payment", key: "A", item_name: "order A", variables: { paid: 12 } });
assert.deepEqual(paid.started.map((s) => s.item_name), ["order A"]);
const shipped = await item(paid.started[0].item_id);
assert.deepEqual([current(shipped), shipped.variables], [["Ship"], { what: "tea", paid: 12 }]);
assert.deepEqual((await ok("GET", `/subscriptions?process_id=${both.id}`)).starts.map((s) => s.key), ["B"]);
console.log("parallel start: the item was created when both messages for the same key had come, with what both carried");

// 4. A conditional start the engine looks at by itself. --------------------------------------------
const soon = new Date(Date.now() + 2500).toISOString().replace(/\.\d+Z$/, "Z");
const watched = await make(`
name: When the time has come (rest3)
nodes:
  - id: begin
    kind: "bpmn:startEvent"
    name: It is time
    data: { event_type: conditional, condition: '=now() > date and time("${soon}")', check_every: 1s }
  - { id: work, kind: "bpmn:task", name: Work }
edges:
  - { from: begin, to: work }
`);
assert.equal((await items(watched)).length, 0, "not yet");
await until("the condition to hold", async () => (await items(watched)).length === 1, 15000);
await sleep(2500);
assert.equal((await items(watched)).length, 1, "it stays true: nothing more is started");
// It would start with every `condition_publish` of the checks that follow: away with it.
await ok("PUT", `/processes/${watched.id}/source`, { source: "name: When the time has come (rest3)\nnodes:\n  - { id: work, kind: \"bpmn:task\", name: Work }\n" });
console.log("conditional start: the engine saw the condition come true by the clock and created one item");

// 5. A sub-process with variables of its own; cron words for working days. -------------------------
const drafting = await make(`
name: Drafting (rest3)
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: draft, kind: "bpmn:subProcess", name: Draft, data: { own_variables: true, output: { text: "=upper case(scratch)" } } }
  - { id: write, kind: "bpmn:task", name: Write, parent: draft, data: { task_type: script, set: { scratch: "title + '!'" } } }
  - { id: look, kind: "bpmn:task", name: Look, parent: draft }
  - { id: books, kind: "bpmn:task", name: Close the books }
  - { id: last, kind: "bpmn:boundaryEvent", name: Last working day, attached_to: books, data: { event_type: timer, cycle: "0 0 18 LW * ?", interrupting: false } }
  - { id: third, kind: "bpmn:boundaryEvent", name: Third Friday, attached_to: books, data: { event_type: timer, cycle: "0 0 9 ? * FRI#3", interrupting: false } }
  - { id: meet, kind: "bpmn:task", name: Review }
edges:
  - { from: start, to: draft }
  - { from: write, to: look }
  - { from: draft, to: books }
  - { from: last, to: meet }
  - { from: third, to: meet }
`);
const d = await register(drafting, "d", { title: "hello" });
assert.deepEqual((await item(d.id)).variables, { title: "hello" }, "what is set inside stays inside");
const out = await close(d.id, "look");
assert.deepEqual([current(out), out.variables], [["Close the books"], { title: "hello", text: "HELLO!" }]);
const due = Object.fromEntries(out.tracking.actions.find((x) => x.node_id === "books").boundaries.map((b) => [b.node_id, new Date(b.due_at)]));
const day = (date) => date.getUTCDay();
assert.ok(day(due.last) >= 1 && day(due.last) <= 5 && due.last.getUTCHours() === 18, `${due.last.toISOString()} is a working day at 18:00`);
for (let n = 1; n <= 3; n++) {
  const next = new Date(due.last.getTime() + n * 86400000);
  assert.ok(next.getUTCMonth() !== due.last.getUTCMonth() || [0, 6].includes(day(next)), "no working day of the month follows it");
}
assert.ok(day(due.third) === 5 && due.third.getUTCDate() >= 15 && due.third.getUTCDate() <= 21, `${due.third.toISOString()} is a third Friday`);
console.log(`scope and cron: a sub-process kept its variables; LW falls on ${due.last.toISOString().slice(0, 10)}, FRI#3 on ${due.third.toISOString().slice(0, 10)}`);
console.log("rest3: ok");
