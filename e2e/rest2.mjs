// What was left of BPMN, over REST, with the server's built-in worker and the engine's clock:
// conditions in scripting languages evaluated by a real interpreter, a cron timer, events with
// several definitions, items created by a receive task and by an event-based gate, compensation
// per run, an event sub-process started by hand. Expects `--seed --workers 1`.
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
const close = (id, node_id, more = {}) => ok("POST", `/items/${id}/states/close`, { node_id, actor: "pl", ...more });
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
const items = (p) => ok("GET", `/items?process_id=${p.id}`).then((r) => r.items);

// 1. Conditions in JavaScript and in Python: the worker runs node and python3. --------------------
const sized = await make(`
name: Sized
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: size, kind: "bpmn:exclusiveGateway", name: How big? }
  - { id: big, kind: "bpmn:task", name: Big }
  - { id: small, kind: "bpmn:task", name: Small }
  - { id: odd, kind: "bpmn:task", name: Odd }
  - { id: tone, kind: "bpmn:inclusiveGateway", name: Which tones? }
  - { id: loud, kind: "bpmn:task", name: Loud }
  - { id: long, kind: "bpmn:task", name: Long }
  - { id: plain, kind: "bpmn:task", name: Plain }
edges:
  - { from: start, to: size }
  - { name: big, from: size, to: big, condition: "order.lines.filter((l) => l.qty > 2).length >= 2 && text.startsWith('rush')", data: { language: javascript } }
  - { name: small, from: size, to: small, condition: "execution.getVariable('order').lines.length === 1", data: { language: javascript } }
  - { name: odd, from: size, to: odd }
  - { from: big, to: tone }
  - { name: loud, from: tone, to: loud, condition: "text.upper() == text", data: { language: python } }
  - { name: long, from: tone, to: long, condition: "len([l for l in order['lines'] if l['qty'] > 2]) >= 2", data: { language: python } }
  - { name: plain, from: tone, to: plain }
`);
assert.equal(sized.resolved.size.performer, "worker");
const order = (lines) => ({ lines: lines.map((qty) => ({ qty })) });
const a = await ok("POST", "/items", { process_id: sized.id, name: "a", variables: { order: order([3, 5, 1]), text: "rush it" } });
await reach(a.id, "Big");
const b = await ok("POST", "/items", { process_id: sized.id, name: "b", variables: { order: order([9]), text: "calm" } });
await reach(b.id, "Small");
const c = await ok("POST", "/items", { process_id: sized.id, name: "c", variables: { order: order([1, 1]), text: "calm" } });
const odd = await reach(c.id, "Odd");
assert.deepEqual(Object.keys(odd.variables).sort(), ["order", "text"], "verdicts are not variables");
await close(a.id, "big", { variables: { text: "RUSH IT" } });
await reach(a.id, "Long,Loud");
// A condition that throws: the gate is a person's to decide.
const d = await ok("POST", "/items", { process_id: sized.id, name: "d", variables: { text: "no order" } });
const failed = await until("the failed job", async () => {
  const i = await item(d.id);
  return i.tracking.jobs.size?.status === "failed" && i;
});
assert.deepEqual(current(failed), ["How big?"]);
const log = await ok("GET", `/jobs/${failed.tracking.jobs.size.id}`);
assert.match(JSON.stringify(log), /order/, "the interpreter's complaint is in the job's log");
const decided = await close(d.id, "size", { outcome: "odd" });
assert.deepEqual(current(decided), ["Odd"]);
console.log("scripted conditions: node and python3 evaluated them on the worker; a failing one is a person's to decide");

// 2. A cron timer fires on the clock; a multiple event takes whichever comes first. ----------------
const ticking = await make(`
name: Ticking
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: either
    kind: "bpmn:intermediateEvent"
    name: Go or three seconds
    data:
      events:
        - { event_type: message, message: go-now, correlation_key: "\${item.name}" }
        - { event_type: timer, duration: PT3S }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: beat, kind: "bpmn:boundaryEvent", name: Every second, attached_to: work, data: { event_type: timer, cycle: "* * * * * *", interrupting: false } }
  - { id: count, kind: "bpmn:task", name: Count, auto_complete: true }
edges:
  - { from: start, to: either }
  - { from: either, to: work }
  - { from: beat, to: count }
`);
const slow = await ok("POST", "/items", { process_id: ticking.id, name: "slow" });
const quick = await ok("POST", "/items", { process_id: ticking.id, name: "quick" });
await ok("POST", "/messages", { name: "go-now", key: "quick" });
assert.deepEqual(current(await item(quick.id)), ["Work"]);
assert.deepEqual(current(await item(slow.id)), ["Go or three seconds"]);
await reach(slow.id, "Work", 10000);
const beats = await until("three beats", async () => {
  const i = await item(quick.id);
  return i.tracking.nodes.count.visits >= 3 && i;
}, 10000);
assert.equal(beats.tracking.actions.find((x) => x.node_id === "work").boundaries[0].due_at.slice(19), ".000Z", "cron fires on whole seconds");
await close(quick.id, "work");
await close(slow.id, "work");
console.log("timers: a cron expression fired every second; a multiple event took the message for one item and the timer for the other");

// 3. Items created by a receive task and by an event-based gate. ----------------------------------
const intake = await make(`
name: Intake
nodes:
  - { id: receive, kind: "bpmn:task", name: Receive claim, data: { task_type: receive, message: claim-filed, instantiate: true } }
  - { id: assess, kind: "bpmn:task", name: Assess }
edges:
  - { from: receive, to: assess }
`);
const filed = await ok("POST", "/messages", { name: "claim-filed", item_name: "claim 1", variables: { amount: 70 } });
assert.deepEqual(filed.started.map((s) => [s.process_id, s.item_name]), [[intake.id, "claim 1"]]);
assert.deepEqual(current(await item(filed.started[0].item_id)), ["Assess"]);
const gated = await make(`
name: Gated intake
nodes:
  - { id: gate, kind: "bpmn:eventBasedGateway", name: How it comes, data: { instantiate: true } }
  - { id: by_mail, kind: "bpmn:intermediateEvent", name: By mail, data: { event_type: message, message: by-mail } }
  - { id: by_clock, kind: "bpmn:intermediateEvent", name: By the clock, data: { event_type: timer, cycle: "R1/PT1S" } }
  - { id: read, kind: "bpmn:task", name: Read }
  - { id: sweep, kind: "bpmn:task", name: Sweep }
edges:
  - { from: gate, to: by_mail }
  - { from: gate, to: by_clock }
  - { from: by_mail, to: read }
  - { from: by_clock, to: sweep }
`);
await ok("POST", "/messages", { name: "by-mail", item_name: "letter" });
const both = await until("the item the timer creates", async () => {
  const list = await items(gated);
  return list.length === 2 && list;
}, 10000);
const places = [];
for (const i of both) places.push(...current(await item(i.id)));
assert.deepEqual(places.sort(), ["Read", "Sweep"]);
console.log("starts: a receive task and an event-based gate created their items, by message and by timer");

// 4. Compensation per run, and an event sub-process started by hand. ------------------------------
const trip = await make(`
name: Trip
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: book
    kind: "bpmn:task"
    name: Book
    data: { task_type: service, multi_instance: { collection: legs, element: leg } }
    run: { command: 'echo "booked $TG_VAR_LEG"; echo "{\\"ref\\": \\"$TG_VAR_LEG-1\\"}" > "$TG_OUTPUT"' }
  - { id: undo, kind: "bpmn:boundaryEvent", attached_to: book, data: { event_type: compensation } }
  - id: cancel
    kind: "bpmn:task"
    name: Cancel booking
    data: { task_type: service, for_compensation: true }
    run: { command: 'echo "cancelled $TG_VAR_LEG" >> "$TG_ARTIFACTS/../cancelled.txt"; echo "cancelled $TG_VAR_LEG"' }
  - { id: confirm, kind: "bpmn:task", name: Confirm }
  - { id: on_storm, kind: "bpmn:subProcess", name: Storm, data: { triggered_by_event: true } }
  - { id: s_start, kind: "bpmn:startEvent", parent: on_storm, data: { event_type: signal, signal: storm-warning } }
  - { id: s_undo, kind: "bpmn:intermediateEvent", name: Undo bookings, parent: on_storm, auto_complete: true, data: { event_type: compensation } }
  - { id: s_tell, kind: "bpmn:task", name: Tell traveller, parent: on_storm }
edges:
  - { from: start, to: book }
  - { from: undo, to: cancel, kind: "bpmn:association" }
  - { from: book, to: confirm }
  - { from: s_start, to: s_undo }
  - { from: s_undo, to: s_tell }
`);
const journey = await ok("POST", "/items", { process_id: trip.id, name: "journey", variables: { legs: ["train", "ferry", "bus"] } });
const booked = await reach(journey.id, "Confirm");
assert.deepEqual(booked.variables.book.results.map((r) => r.ref), ["train-1", "ferry-1", "bus-1"]);
assert.deepEqual(booked.tracking.event_subs.map((e) => [e.name, e.can_start]), [["Storm", true]]);
// Nobody sent the signal: the event sub-process is started by hand, and undoes each booking by itself.
await ok("POST", `/items/${journey.id}/event-subs/start`, { event_sub: "Storm", actor: "pl" });
const undone = await reach(journey.id, "Tell traveller");
assert.equal(undone.tracking.nodes.cancel.visits, 3);
const cancelled = (await ok("GET", `/items/${journey.id}/history`)).jobs.filter((j) => j.node_id === "cancel");
assert.deepEqual(cancelled.map((j) => j.status), ["succeeded", "succeeded", "succeeded"]);
console.log("compensation: each of three runs was undone by its own command, in an event sub-process started by hand");

// 5. The seeded example: decisions from a DMN file, FEEL, and the bookings taken back. -------------
const files = (await ok("GET", "/decisions")).decisions.filter((f) => f.key === "dinner");
assert.deepEqual(files.map((f) => f.decisions.map((d) => d.name)), [["Dish", "Beverages", "Price per guest"]]);
const tried = await ok("POST", "/decisions/dinner/evaluate", {
  decision: "Beverages",
  variables: { season: "Fall", guestCount: 4, guestsWithChildren: true },
});
assert.deepEqual(tried.result, ["Aecht Schlenkerla Rauchbier", "Apple Juice", "Water"]);
const unreadable = await call("POST", "/decisions", { source: "<definitions><decision id='d' name='D'><literalExpression><text>if x then</text></literalExpression></decision></definitions>" });
assert.equal(unreadable.status, 200);
assert.match(unreadable.body.warnings.join(), /of 'D' cannot be read/, "a decision that cannot be read is said at import");
await ok("DELETE", `/decisions/${unreadable.body.id}`);
const { templates } = await ok("GET", "/templates");
const dinner = await ok("POST", `/templates/${templates.find((t) => t.name.startsWith("Dinner booking")).id}/processes`, { name: "Dinner at the mill" });
assert.deepEqual(dinner.warnings, []);
const asked = await ok("POST", "/messages", {
  name: "booking-request",
  item_name: "smith",
  variables: { season: "Winter", guestCount: 10, guestsWithChildren: true },
});
const smith = asked.started[0].item_id;
const waiting = await reach(smith, "Deposit paid, or two days");
assert.deepEqual(
  [waiting.variables.dish, waiting.variables.beverages, waiting.variables.per_guest, waiting.variables.price, waiting.variables.tables],
  ["Stew", ["Guiness", "Apple Juice", "Water"], 12, 129, ["table 1", "table 2", "table 3"]],
);
await ok("POST", "/messages", { name: "deposit-paid", key: "smith" });
assert.deepEqual(current(await item(smith)), ["Confirm booking"]);
await ok("POST", `/items/${smith}/event-subs/start`, { event_sub: "Cancelled", actor: "pl" });
const over = await until("the cancelled booking", async () => {
  const i = await item(smith);
  return i.status === "completed" && i;
});
assert.equal(over.variables.cancelled, true);
const released = (await ok("GET", `/items/${smith}/history`)).jobs.filter((j) => j.node_id === "release");
assert.deepEqual(released.map((j) => j.status), ["succeeded", "succeeded", "succeeded"]);
// A small party in summer goes straight to the manual action.
const jones = await ok("POST", "/items", { process_id: dinner.id, name: "jones", variables: { season: "Summer", guestCount: 2, guestsWithChildren: false } });
const small = await reach(jones.id, "Confirm booking");
assert.deepEqual([small.variables.dish, small.variables.price, small.variables.tables], ["Light Salad and a nice Steak", 70, ["table 1"]]);
console.log("example: DMN decisions and FEEL planned the dinner; cancelling released each table");
console.log("rest2: ok");
