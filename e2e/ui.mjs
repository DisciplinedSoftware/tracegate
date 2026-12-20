// Browser check of the UI against the running server: the three tracking
// indicators, driving a gate from the GUI, attaching a note, editing a diagram,
// and following the engine: commands run by a worker, gates it decides, and the
// manual action it stops at. The server must run with `--seed --workers 1`.
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import fs from "node:fs";
import assert from "node:assert/strict";
import { crossings, drawn, measure, untidy } from "./geometry.mjs";
import { signIn } from "./desktop.mjs";
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dir = process.env.E2E_DIR ?? ".";
const out = `${dir}/shots/`;
fs.mkdirSync(out, { recursive: true });
// Written by rest.mjs, which must run first.
const { process: pid, core: i1, io: i2 } = JSON.parse(fs.readFileSync(`${dir}/ids.json`, "utf8"));
const api = async (path, init) => (await fetch(`${base}/api${path}`, init)).json();
const post = (path, body) => api(path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const ctx = await browser.newContext({ viewport: { width: 1600, height: 900 } });
await signIn(ctx);
const page = await ctx.newPage();
const errors = [];
page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
page.on("pageerror", (e) => errors.push(String(e)));
// A diagram is photographed once it shows the lines the backend worked out for it.
const shot = async (name, opts = {}) => {
  if (await page.locator(".canvas").count()) await page.waitForSelector(".canvas[data-drawn='yes']", { timeout: 5000 }).catch(() => {});
  await page.waitForTimeout(600);
  await page.screenshot({ path: `${out}${name}.png`, ...opts });
};

// --- status report
await page.goto(base + "/"); await page.waitForSelector(".table tbody tr:nth-child(2)");
assert.ok((await page.locator(".table tbody tr").count()) >= 2);
await page.fill(".actor input", "pl-gui");
await shot("1-status");

// --- item page: indicators
await page.goto(`${base}/items/${i1}`); await page.waitForSelector(".tg-node");
const node = (name) => page.locator(".tg-node", { hasText: name }).first();
assert.equal(await page.locator(".tg-node.is-active").count(), 1, "exactly one current state");
assert.match(await page.locator(".tg-node.is-active").innerText(), /Wait for Rust commit/);
assert.ok(await page.locator(".tg-node.is-active .pulse").count(), "current state has the pulse marker");
assert.ok((await page.locator(".tg-node.is-visited").count()) >= 10, "visited states are marked");
assert.ok((await page.locator(".tg-node.is-unvisited").count()) >= 4, "unreached states are dimmed");
assert.match(await node("Numerical equivalence").locator(".badge.attach").first().getAttribute("title"), /note/);
assert.equal(await node("Numerical equivalence").locator(".badge.attach").count(), 2, "note badge and document badge");
assert.match(await node("Fortran inventory").locator(".badge.visits").innerText(), /2/);
const strokes = await page.locator("path.tg-edge").evaluateAll((els) => els.map((e) => e.style.stroke));
const green = strokes.filter((s) => s.includes("18, 146, 90")).length;
assert.ok(green >= 12 && green < strokes.length, `traversed edges are green (${green} of ${strokes.length})`);
await shot("2-item");
await shot("2b-item-zoom", { clip: { x: 300, y: 300, width: 800, height: 380 } });

// --- drive the process from the GUI: close the wait event, then the action, then choose a gate outcome
await page.getByRole("button", { name: /Close → Cargo checks/ }).click();
await page.getByRole("button", { name: /Close → Checks pass\?/ }).click();
await page.getByRole("button", { name: /^yes → Numerical equivalence/ }).waitFor();
await page.getByPlaceholder("Reason or remark (optional)").fill("green on commit abc123");
await page.getByRole("button", { name: /^yes → Numerical equivalence/ }).click();
await page.waitForSelector(".tg-node.is-active:has-text('Numerical equivalence')");
let item = await api(`/items/${i1}`);
assert.equal(item.tracking.current[0].node_name, "Numerical equivalence");
assert.equal(item.attachments.checks_pass.item_notes, 1, "closing note was attached to the gate");
const hist = await api(`/items/${i1}/history`);
assert.ok(hist.events.some((e) => e.kind === "closed" && e.actor === "pl-gui"), "GUI actor is recorded");

// --- node details and attaching a note from the GUI
await node("Numerical equivalence").click();
await page.getByPlaceholder(/Add a note to Numerical equivalence/).fill("Second run after the Bessel fix.");
await page.getByRole("button", { name: "Add note" }).click();
await page.waitForSelector(".note-list li:has-text('Second run')");
item = await api(`/items/${i1}`);
assert.equal(item.attachments.numerical_equivalence.item_notes, 2);
await shot("3-item-node");
await page.getByRole("tab", { name: "History" }).click(); await page.waitForSelector(".timeline .event");
await shot("4-item-history");

// --- manual gate/action: sign-off waits for a manual start
for (const body of [{}, { outcome: "yes" }, {}, { outcome: "yes" }]) {
  await api(`/items/${i1}/states/close`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
}
await page.getByRole("tab", { name: "State" }).click();
await page.waitForSelector(".tg-node.is-pending:has-text('Sign-off')");
await shot("5-item-pending");
await page.getByRole("button", { name: "Start", exact: true }).click();
await page.waitForSelector(".tg-node.is-active:has-text('Sign-off')");

// --- process editor: palette, properties, autosave
await page.goto(`${base}/processes/${pid}`); await page.waitForSelector(".tg-node");
assert.ok(await page.locator(".badge.occupancy").count(), "items are shown on the process diagram");
await shot("6-process");
// Opening a process and looking at it changes nothing on the server.
const opened = await api(`/processes/${pid}`);
await page.waitForTimeout(1500);
assert.equal((await api(`/processes/${pid}`)).version, opened.version, "viewing does not save");
const before = opened.graph.nodes.length;
await page.locator(".palette-item", { hasText: "Annotation" }).click();
await page.locator(".props .field input").first().fill("Tolerance is 1e-6 relative");
await page.waitForSelector(".save-saved");
let proc = await api(`/processes/${pid}`);
assert.equal(proc.graph.nodes.length, before + 1, "palette click added a node on the server");
assert.ok(proc.graph.nodes.some((n) => n.kind === "bpmn:textAnnotation" && n.name === "Tolerance is 1e-6 relative"));
// Backspace while typing a name edits the text; it must not delete the selected element.
const nameField = page.locator(".props .field input").first();
await nameField.press("End"); await nameField.press("Backspace"); await nameField.press("Backspace");
await page.waitForSelector(".save-saved");
proc = await api(`/processes/${pid}`);
assert.ok(proc.graph.nodes.some((n) => n.name === "Tolerance is 1e-6 relati"), "the element survives Backspace in its name field");
// With the canvas focused, Delete does remove the selected element.
await page.locator(".tg-node", { hasText: "Tolerance is 1e-6 relati" }).click();
await page.keyboard.press("Delete");
await page.waitForFunction(() => !document.querySelector(".tg-node.kind-bpmn-textAnnotation"));
await page.waitForSelector(".save-saved");
assert.equal((await api(`/processes/${pid}`)).graph.nodes.length, before);
// select a gate and make it manual
await page.locator(".tg-node", { hasText: "Fast enough?" }).click();
await page.locator(".field", { hasText: "Starts" }).locator("select").selectOption("manual");
await page.waitForSelector(".save-saved");
proc = await api(`/processes/${pid}`);
assert.equal(proc.resolved.fast_enough.trigger, "manual", "gate switched to manual start from the GUI");
await shot("7-process-gate-selected");
// code tab shows the same thing as YAML
await page.getByRole("tab", { name: "Code" }).click(); await page.waitForSelector(".cm-content");
await page.locator(".cm-content", { hasText: "kind: bpmn:startEvent" }).waitFor();
await shot("8-code");
// Edit the code and apply it: the diagram and the server follow.
const source = (await api(`/processes/${pid}/source?format=yaml`)).source;
await page.locator(".cm-content").click();
await page.keyboard.press("ControlOrMeta+A");
await page.keyboard.insertText(source.replace("name: Performance", "name: Performance benchmark"));
await page.getByRole("button", { name: "Apply to diagram" }).click();
await page.getByRole("button", { name: "Apply to diagram" }).and(page.locator(":disabled")).waitFor();
assert.equal(await page.locator(".cm-content").count(), 1, "the code stays open after applying");
proc = await api(`/processes/${pid}`);
assert.equal(proc.graph.nodes.find((n) => n.id === "performance").name, "Performance benchmark", "code edit reached the server");
await page.getByRole("tab", { name: "Diagram" }).click();
await page.waitForSelector(".tg-node:has-text('Performance benchmark')");
assert.equal(await page.locator(".save-saved").count(), 1);
await page.getByRole("tab", { name: "Report" }).click(); await page.waitForSelector(".table"); await shot("9-report");

// --- execution: who performs what, shown on the diagram
const autoTpl = (await api("/templates")).templates.find((t) => t.name.startsWith("Automated checks"));
assert.ok(autoTpl, "the server was started with --seed");
const auto = await post(`/templates/${autoTpl.id}/processes`, { name: "UI automated checks" });
await page.goto(`${base}/processes/${auto.id}`); await page.waitForSelector(".tg-node");
assert.equal(await node("Run checks").locator(".performer-worker").count(), 1, "a worker action carries the gear");
assert.equal(await node("Sign-off").locator(".performer-person").count(), 1, "a manual action carries the person");
assert.equal(await node("Checks pass?").locator(".badge.auto").count(), 1, "a gate with conditions is marked as decided by the engine");
assert.match(await node("Approved?").locator(".badge.manual").getAttribute("title"), /person decides/);
assert.match(await node("Wait 3 s").innerText(), /after 3s/);
assert.equal(await page.locator(".tg-edge-label", { hasText: "checks.ok" }).count(), 1, "conditions are shown on their flows");
assert.equal(await page.locator(".tg-edge-default").count(), 2, "default flows carry the slash mark");
await shot("12-exec-editor");
// Edit a command and a condition in the properties panel; both are saved.
await node("Measure").click();
const command = page.locator(".run-fields textarea").first();
assert.match(await command.inputValue(), /score/);
await command.fill(`echo '{"score": 0.95}' > "$TG_OUTPUT"`);
await page.waitForSelector(".save-saved");
await shot("13-exec-command");
await page.locator(".tg-edge-label", { hasText: "measure.score" }).click();
const condition = page.locator(".field", { hasText: "Condition" }).locator("input");
assert.equal(await condition.inputValue(), "measure.score >= 0.9");
await condition.fill("measure.score >= 0.5");
await page.waitForSelector(".save-saved");
let autoProc = await api(`/processes/${auto.id}`);
assert.match(autoProc.graph.nodes.find((n) => n.id === "measure").run.command, /0\.95/, "the edited command reached the server");
assert.equal(autoProc.graph.edges.find((e) => e.source === "good_enough" && e.target === "sign_off").condition, "measure.score >= 0.5");
assert.deepEqual(autoProc.warnings, []);
await page.reload(); await page.waitForSelector(".tg-node");
await node("Measure").click();
assert.match(await page.locator(".run-fields textarea").first().inputValue(), /0\.95/, "the command is still there after a reload");
// Switching an action to a person removes its command; switching back and typing one restores it.
await node("Prepare").click();
const performedBy = page.locator(".field", { hasText: "Performed by" }).locator("select");
const prepared = await page.locator(".run-fields textarea").first().inputValue();
await performedBy.selectOption("person");
await page.waitForSelector(".save-saved");
autoProc = await api(`/processes/${auto.id}`);
assert.equal(autoProc.resolved.prepare.performer, "person");
assert.equal(await node("Prepare").locator(".performer-person").count(), 1);
await performedBy.selectOption("worker");
await page.locator(".run-fields textarea").first().fill(prepared);
await page.waitForSelector(".save-saved");
assert.equal((await api(`/processes/${auto.id}`)).resolved.prepare.performer, "worker");

// --- execution: register an item with a variable; the engine runs it to the manual action
await page.getByRole("tab", { name: /Items/ }).click();
await page.getByLabel("Item name").fill("ui-auto-1");
await page.getByRole("button", { name: "Add a variable" }).click();
await page.getByLabel("Variable name").fill("owner");
await page.getByLabel("Variable value").fill("ui");
await page.getByRole("button", { name: "Register item" }).click();
await page.getByRole("link", { name: "ui-auto-1" }).click();
await page.waitForSelector(".tg-node");
// The example loops once through a 3 s timer before it reaches the manual action.
await page.waitForSelector(".tg-node.is-active:has-text('Sign-off')", { timeout: 60_000 });
const autoItem = (await api(`/items?process_id=${auto.id}`)).items[0].id;
item = await api(`/items/${autoItem}`);
assert.equal(item.variables.owner, "ui", "the variable typed in the form was stored");
assert.equal(item.tracking.rework_count, 1, "the checks failed once and looped back");
assert.equal(item.variables.checks.run, 2);
assert.equal(item.variables.measure.score, 0.95, "the edited command is the one that ran");
assert.equal(item.attachments.checks.item_documents, 2, "one log per run of the checks");
assert.equal(item.attachments.prepare.item_documents, 2, "the log and the file the command produced");
assert.match(await page.locator(".head-facts").innerText(), /1\s*rework/);
assert.equal(await page.locator(".banner.problems").count(), 0, "nothing needs attention");
assert.match(await page.locator(".action-card").innerText(), /Manual action: a person does the work/);
assert.equal(await node("Run checks").locator(".performer-worker").count(), 1);
assert.match(await node("Run checks").locator(".badge.visits").innerText(), /2/);
await shot("14-exec-item");
// The state of a worker action: its command and every run with its log.
await node("Run checks").click();
await page.locator(".jobs li").nth(1).waitFor();
assert.equal(await page.locator(".jobs li").count(), 2);
assert.match(await page.locator(".command-box pre").innerText(), /TG_RUN/);
assert.match(await page.locator(".jobs li").last().innerText(), /did not pass[\s\S]*run 1[\s\S]*exit code 1/);
const logHref = await page.locator(".jobs li .log-link").first().getAttribute("href");
assert.match(await (await fetch(base + logHref)).text(), /checking ui-auto-1, run 2[\s\S]*# exit code 0/);
await shot("15-exec-node");
// Variables: the results of the commands, and one set from the GUI.
await page.getByRole("tab", { name: /Variables/ }).click();
assert.ok((await page.locator(".variables li").count()) >= 4);
await page.getByLabel("Variable name").fill("reviewer");
await page.getByLabel("Variable value").fill("42");
await page.getByRole("button", { name: "Set", exact: true }).click();
await page.waitForSelector(".variables li:has-text('reviewer')");
assert.equal((await api(`/items/${autoItem}`)).variables.reviewer, 42, "a number typed in the GUI is stored as a number");
await shot("16-exec-variables");
await page.getByRole("tab", { name: "History" }).click(); await page.waitForSelector(".timeline .event-job");
assert.ok(await page.locator(".timeline .by-engine").count(), "what the engine did is told apart from what people did");
await shot("17-exec-history");
// The manual action and the manual gate are closed from the GUI.
await page.getByRole("tab", { name: "State" }).click();
await page.getByRole("button", { name: /Close → Approved\?/ }).click();
await page.getByRole("button", { name: /^yes → Done/ }).click();
await page.waitForSelector(".title-row .pill-completed");
item = await api(`/items/${autoItem}`);
assert.equal(item.status, "completed");
const autoHistory = await api(`/items/${autoItem}/history`);
assert.ok(autoHistory.visits.some((v) => v.node_id === "sign_off" && v.close_actor === "pl-gui"), "the person who closed the manual action is recorded");
assert.ok(autoHistory.visits.some((v) => v.node_id === "checks_pass" && v.close_actor === "engine"));

// --- execution: what needs a person (a failed command, no worker for a pool) and stepping in by hand
const stuckSource = `
name: UI stuck cases
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: both, kind: "bpmn:parallelGateway" }
  - { id: broken, kind: "bpmn:task", name: Broken step, run: { command: "echo about to fail; exit 3" } }
  - { id: passed, kind: "bpmn:exclusiveGateway", name: "Passed?" }
  - { id: good, kind: "bpmn:endEvent", name: Good }
  - { id: bad, kind: "bpmn:endEvent", name: Bad }
  - { id: remote, kind: "bpmn:task", name: Remote build, run: { command: "make all", pool: nowhere } }
  - { id: built, kind: "bpmn:endEvent", name: Built }
edges:
  - { from: start, to: both }
  - { from: both, to: broken }
  - { from: both, to: remote }
  - { from: broken, to: passed }
  - { from: passed, to: good, name: "yes", condition: broken.ok }
  - { from: passed, to: bad, name: "no" }
  - { from: remote, to: built }
`;
const stuck = await post("/processes", { source: stuckSource });
const stuckItem = (await post("/items", { process_id: stuck.id, name: "ui-stuck-1" })).id;
await page.goto(`${base}/items/${stuckItem}`); await page.waitForSelector(".tg-node");
await page.waitForSelector(".banner.problems:has-text('exit code 3')", { timeout: 30_000 });
assert.match(await page.locator(".banner.problems").innerText(), /No worker of this desktop serves the pool 'nowhere'/);
assert.equal(await node("Broken step").locator(".badge.job-failed").count(), 1, "the failed job is marked on the current node");
const card = (name) => page.locator(".action-card", { hasText: name });
assert.match(await card("Broken step").innerText(), /The command failed and waits for a person/);
assert.match(await card("Remote build").innerText(), /queued for pool\s*nowhere/);
await shot("18-exec-stuck");
await page.goto(base + "/"); await page.waitForSelector(".workers-panel .worker-list");
assert.match(await page.locator(".workers-panel").innerText(), /queued for pool\s*nowhere\s*, which no worker serves: Tracegate was started with\s*--pool/);
assert.ok(await page.locator(".workers-panel .worker-list .online").count(), "the built-in worker is listed as online");
assert.ok(Number(await page.locator(".tile-button .tile-value").innerText()) >= 1, "the needs-attention count");
const stuckRow = page.locator(".table tbody tr", { hasText: "ui-stuck-1" });
assert.equal(await stuckRow.locator(".attention").count(), 1);
assert.match(await stuckRow.innerText(), /worker: failed[\s\S]*exit code 3/);
await shot("19-exec-status");
// Cancel the job nobody will take, then close both states by hand: one as failed, one as passed.
await page.goto(`${base}/items/${stuckItem}`); await page.waitForSelector(".action-card");
await card("Remote build").getByRole("button", { name: "Cancel" }).click();
await card("Remote build").getByRole("button", { name: "Retry" }).waitFor();
assert.equal((await api(`/items/${stuckItem}`)).tracking.jobs.remote.status, "cancelled");
await card("Broken step").getByRole("button", { name: "Failed" }).click();
await card("Broken step").waitFor({ state: "detached" });
await card("Remote build").getByRole("button", { name: "Passed" }).click();
await page.waitForSelector(".title-row .pill-completed");
item = await api(`/items/${stuckItem}`);
assert.deepEqual([item.variables.broken.ok, item.variables.broken.manual, item.variables.remote.ok], [false, true, true]);
assert.equal(item.tracking.nodes.bad.visits, 1, "closed as failed, the gate sent the item down its default flow");
assert.equal(item.tracking.nodes.good, undefined);

// --- BPMN structure: a sub-process frame, a boundary event and an event-based gate, edited and run from the GUI
const structSource = `
name: UI structure
nodes:
  - { id: begin, kind: "bpmn:startEvent", position: { x: 40, y: 197 } }
  - { id: sub, kind: "bpmn:subProcess", name: Prepare, position: { x: 130, y: 100 }, size: { width: 520, height: 290 } }
  - { id: s, kind: "bpmn:startEvent", parent: sub, position: { x: 160, y: 187 } }
  - { id: draft, kind: "bpmn:task", name: Draft, parent: sub, position: { x: 250, y: 170 } }
  - { id: slow, kind: "bpmn:boundaryEvent", name: Too slow, attached_to: draft, position: { x: 330, y: 222 }, data: { event_type: timer, duration: 1h } }
  - { id: nudge, kind: "bpmn:task", name: Nudge, parent: sub, position: { x: 400, y: 290 } }
  - { id: spare, kind: "bpmn:task", name: Spare, parent: sub, position: { x: 400, y: 120 } }
  - { id: prepared, kind: "bpmn:endEvent", name: Prepared, parent: sub, position: { x: 580, y: 187 } }
  - { id: extra, kind: "bpmn:task", name: Extra, position: { x: 130, y: 470 } }
  - { id: late, kind: "bpmn:boundaryEvent", name: Late, attached_to: extra, position: { x: 210, y: 522 }, data: { event_type: timer, duration: 2h } }
  - { id: answer, kind: "bpmn:eventBasedGateway", name: "Answer?", position: { x: 730, y: 190 } }
  - { id: accepted, kind: "bpmn:intermediateEvent", name: Accepted, position: { x: 860, y: 137 }, data: { event_type: message, message: accepted, correlation_key: "\${item.name}" } }
  - { id: week, kind: "bpmn:intermediateEvent", name: A week, position: { x: 860, y: 257 }, data: { event_type: timer, duration: 7d } }
  - { id: done, kind: "bpmn:endEvent", name: Done, position: { x: 980, y: 137 } }
  - { id: dropped, kind: "bpmn:endEvent", name: Dropped, position: { x: 980, y: 257 } }
edges:
  - { from: begin, to: sub }
  - { from: s, to: draft }
  - { from: draft, to: prepared }
  - { from: slow, to: nudge }
  - { from: nudge, to: prepared }
  - { from: sub, to: answer }
  - { from: answer, to: accepted }
  - { from: answer, to: week }
  - { from: accepted, to: done }
  - { from: week, to: dropped }
`;
const struct = await post("/processes", { source: structSource });
assert.ok(struct.id, JSON.stringify(struct));
const structure = async () => Object.fromEntries((await api(`/processes/${struct.id}`)).graph.nodes.map((n) => [n.id, n]));
const links = (nodes) => Object.fromEntries(Object.values(nodes).filter((n) => n.parent || n.attached_to).map((n) => [n.id, [n.parent ?? null, n.attached_to ?? null]]));
const original = await structure();
const expectedLinks = links(original);
assert.deepEqual(expectedLinks.slow, ["sub", "draft"], "the server keeps a boundary event where its action lives");
await page.goto(`${base}/processes/${struct.id}`); await page.waitForSelector(".tg-node.is-frame");
assert.equal(await page.locator(".tg-node.is-frame").count(), 1, "the sub-process is drawn as a frame");
assert.equal(await page.locator(".tg-node.is-boundary").count(), 2);
assert.equal(await node("Answer?").locator(".badge.auto").count(), 1, "the event-based gate is marked as waiting for its first event");
assert.match(await node("Accepted").innerText(), /message 'accepted'/);
assert.match(await node("Too slow").innerText(), /after 1h/);
await page.waitForTimeout(1200);
assert.equal((await api(`/processes/${struct.id}`)).version, struct.version, "opening a diagram with frames does not change it");
await shot("21-structure-editor");
const drag = async (locator, dx, dy, at = { x: 0.5, y: 0.5 }) => {
  const box = await locator.boundingBox();
  const [x, y] = [box.x + (at.px ?? box.width * at.x), box.y + (at.py ?? box.height * at.y)];
  await page.mouse.move(x, y); await page.mouse.down();
  for (let i = 1; i <= 8; i++) await page.mouse.move(x + (dx * i) / 8, y + (dy * i) / 8);
  await page.mouse.up();
  await page.waitForSelector(".save-saved");
};
const moved = (a, b) => [b.position.x - a.position.x, b.position.y - a.position.y];
// (a) Move the frame: everything inside it and the boundary event on an inner step go with it.
await drag(page.locator(".tg-node.is-frame"), 70, 50, { px: 90, py: 12 });
let now = await structure();
const [fx, fy] = moved(original.sub, now.sub);
assert.ok(fx > 20 && fy > 20, `the frame moved (${fx}, ${fy})`);
for (const id of ["s", "draft", "slow", "nudge", "spare", "prepared"]) {
  assert.deepEqual(moved(original[id], now[id]), [fx, fy], `${id} moved with the frame`);
}
assert.deepEqual(moved(original.extra, now.extra), [0, 0], "what is outside stays");
assert.deepEqual(links(now), expectedLinks, "moving keeps what is inside what");
// Move one inner step: its boundary event goes with it, its neighbours stay.
const beforeStep = now;
await drag(node("Draft"), 24, 18);
now = await structure();
const [sx, sy] = moved(beforeStep.draft, now.draft);
assert.ok(sx > 5 && sy > 5, `the step moved (${sx}, ${sy})`);
assert.deepEqual(moved(beforeStep.slow, now.slow), [sx, sy], "the boundary event stays on its action");
assert.deepEqual(moved(beforeStep.nudge, now.nudge), [0, 0]);
assert.deepEqual(links(now), expectedLinks);
// A step dragged out of the frame no longer belongs to it; dragged back in, it does again.
await drag(node("Spare"), 0, -190);
now = await structure();
assert.equal(now.spare.parent, undefined, "dragged out of the frame");
assert.deepEqual(now.sub.size, beforeStep.sub.size, "the frame did not follow it");
await drag(node("Spare"), 0, 190);
assert.equal((await structure()).spare.parent, "sub", "dragged back in");
// Edit the boundary event in the panel.
await node("Too slow").click();
assert.match(await page.locator(".bpmn-fields").first().innerText(), /Sits on\s+Draft/);
await page.locator(".field", { hasText: "Duration" }).locator("input").fill("2h");
await page.waitForSelector(".save-saved");
await page.reload(); await page.waitForSelector(".tg-node.is-frame");
now = await structure();
assert.equal(now.slow.data.duration, "2h", "the boundary event's duration was saved");
assert.deepEqual(links(now), expectedLinks, "every parent and attached_to survived the edits and a reload");
assert.match(await node("Too slow").innerText(), /after 2h/);
// (b) Delete an action that carries a boundary event: both go, and the save succeeds.
await node("Extra").click();
await page.keyboard.press("Delete");
await page.waitForFunction(() => ![...document.querySelectorAll(".tg-node")].some((n) => n.textContent.includes("Extra")));
await page.waitForSelector(".save-saved");
now = await structure();
assert.ok(!now.extra && !now.late, "the action and its boundary event are gone");
assert.equal(await page.locator(".banner").count(), 0, "nothing was refused by the server");
assert.equal(await page.locator(".tg-node.is-boundary").count(), 1);
// A boundary event needs an action to sit on.
await page.locator(".pane, .react-flow__pane").first().click({ position: { x: 30, y: 30 } });
await page.locator(".palette-item", { hasText: "Boundary event" }).click();
assert.match(await page.locator(".canvas-hint").innerText(), /sits on an action/);
await node("Nudge").click();
await page.locator(".palette-item", { hasText: "Boundary event" }).click();
await page.waitForSelector(".save-saved");
now = await structure();
const added = Object.values(now).find((n) => n.kind === "bpmn:boundaryEvent" && n.attached_to === "nudge");
assert.ok(added && added.parent === "sub", "a boundary event added by a click sits on the selected action");
await page.keyboard.press("Delete");
await page.waitForSelector(".save-saved");
assert.equal(Object.values(await structure()).filter((n) => n.kind === "bpmn:boundaryEvent").length, 1);
assert.deepEqual((await api(`/processes/${struct.id}`)).warnings.filter((w) => !w.includes("Spare")), []);

// (c) An item in it: inside the frame, a boundary path taken by hand, a message through the dialog.
const structItem = (await post("/items", { process_id: struct.id, name: "ui-struct-1" })).id;
page.on("dialog", (d) => d.accept());
await page.goto(`${base}/items/${structItem}`); await page.waitForSelector(".tg-node.is-active");
assert.match(await page.locator(".tg-node.is-active").innerText(), /Draft/);
assert.equal(await page.locator(".tg-node.is-frame.is-inside").count(), 1, "the frame is shown as in progress inside");
assert.equal(await page.locator(".tg-node.is-frame .pulse").count(), 0, "only the inner state pulses");
assert.equal(await page.locator(".tg-node.is-boundary.is-armed").count(), 1, "the boundary timer is shown as listening");
assert.match(await page.locator(".inside-list").innerText(), /Prepare[\s\S]*inner steps are open/);
assert.match(await card("Draft").locator(".boundaries").innerText(), /Too slow/);
await shot("22-structure-item");
await card("Draft").getByRole("button", { name: /Too slow/ }).click();
await page.waitForSelector(".tg-node.is-active:has-text('Nudge')");
assert.equal(await node("Draft").locator(".badge.state-interrupted").count(), 1, "the interrupted state is marked");
item = await api(`/items/${structItem}`);
assert.equal(item.tracking.nodes.draft.interrupted, 1);
assert.deepEqual(item.tracking.inside.map((v) => v.node_name), ["Prepare"]);
await page.getByRole("button", { name: /Close → Prepared/ }).click();
// The sub-process is done: the item waits at the event-based gate for a message or a timer.
await page.waitForSelector(".tg-node.is-active:has-text('Answer?')");
assert.match(await card("Answer?").innerText(), /Waits for message\s*accepted\s*with key\s*ui-struct-1/);
assert.equal(await page.locator(".inside-list").count(), 0);
await shot("23-structure-gate");
await page.getByRole("tab", { name: "History" }).click(); await page.waitForSelector(".timeline .event-interrupted");
await shot("24-structure-history");
await page.goto(base + "/"); await page.waitForSelector(".table");
const structRow = page.locator(".table tbody tr", { hasText: "ui-struct-1" });
assert.match(await structRow.innerText(), /Answer\?[\s\S]*'accepted'/, "the status page says which message the item waits for");
await page.getByRole("button", { name: /Send message or signal/ }).click();
const dialog = page.getByRole("dialog");
await dialog.getByLabel("Name").fill("accepted");
await dialog.getByLabel("Key").fill("no-such-item");
await dialog.getByRole("button", { name: "Send" }).click();
await dialog.locator(".delivery.none").waitFor();
await dialog.getByLabel("Key").fill("ui-struct-1");
await dialog.getByLabel("Variables").fill('{"by": "customer"}');
await dialog.getByRole("button", { name: "Send" }).click();
await dialog.locator(".delivery.ok").waitFor();
assert.match(await dialog.locator(".delivery").innerText(), /Received by\s+ui-struct-1\s+at\s+Accepted/);
await shot("25-structure-message");
item = await api(`/items/${structItem}`);
assert.equal(item.status, "completed");
assert.equal(item.variables.by, "customer", "the message's variables arrived");
assert.equal(item.tracking.nodes.done.visits, 1);
assert.equal(item.tracking.jobs.week.status, "cancelled", "the timer that lost is gone");
await dialog.getByRole("button", { name: "Close" }).first().click();

// --- BPMN: the seeded example with a multi-instance action, a sub-process and boundary events
const modTpl = (await api("/templates")).templates.find((t) => t.name.startsWith("Module checks"));
if (modTpl) {
  const mod = await post(`/templates/${modTpl.id}/processes`, { name: "UI module checks" });
  const modItem = (await post("/items", { process_id: mod.id, name: "ui-modules-1" })).id;
  await page.goto(`${base}/items/${modItem}`); await page.waitForSelector(".tg-node");
  await page.waitForSelector(".tg-node.is-active:has-text('Approve release')", { timeout: 90_000 });
  assert.equal(await node("Test module").locator(".activity-marks").count(), 1, "the multi-instance mark");
  assert.match(await card("Approve release").locator(".boundaries").innerText(), /After 10 s[\s\S]*Withdrawn/);
  await shot("26-modules-item");
}

// --- BPMN: the sub-process family, drawn and edited: an event sub-process, a transaction, an ad-hoc sub-process
const flavourSource = `
name: UI flavours
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: booking, kind: "bpmn:subProcess", name: Booking, data: { transaction: true } }
  - { id: hotel, kind: "bpmn:task", name: Book hotel, parent: booking }
  - { id: hotel_c, kind: "bpmn:boundaryEvent", attached_to: hotel, data: { event_type: compensation } }
  - { id: cancel_hotel, kind: "bpmn:task", name: Cancel hotel, parent: booking, data: { for_compensation: true } }
  - { id: fine, kind: "bpmn:exclusiveGateway", name: "All fine?", parent: booking }
  - { id: booked, kind: "bpmn:endEvent", parent: booking }
  - { id: failed, kind: "bpmn:endEvent", name: Give up, parent: booking, data: { event_type: cancel } }
  - { id: cancelled, kind: "bpmn:boundaryEvent", name: Cancelled, attached_to: booking, data: { event_type: cancel } }
  - { id: dig, kind: "bpmn:subProcess", name: Investigate }
  - { id: logs, kind: "bpmn:task", name: Read logs, parent: dig }
  - { id: ask, kind: "bpmn:task", name: Ask the author, parent: dig }
  - { id: apologise, kind: "bpmn:task", name: Apologise }
  - { id: finish, kind: "bpmn:endEvent", name: Finished }
  - { id: on_note, kind: "bpmn:subProcess", name: On note, data: { triggered_by_event: true } }
  - { id: n_start, kind: "bpmn:startEvent", parent: on_note, data: { event_type: signal, signal: ui-note, interrupting: false } }
  - { id: log, kind: "bpmn:task", name: Log it, parent: on_note }
edges:
  - { from: start, to: booking }
  - { from: hotel, to: fine }
  - { from: fine, to: booked, name: "yes" }
  - { from: fine, to: failed, name: "no" }
  - { from: hotel_c, to: cancel_hotel, kind: "bpmn:association" }
  - { from: booking, to: dig }
  - { from: cancelled, to: apologise }
  - { from: dig, to: finish }
  - { from: apologise, to: finish }
  - { from: n_start, to: log }
`;
const flavours = await post("/processes", { source: flavourSource });
assert.ok(flavours.id, JSON.stringify(flavours));
assert.deepEqual(flavours.warnings, []);
const flavourNodes = async () => Object.fromEntries((await api(`/processes/${flavours.id}`)).graph.nodes.map((n) => [n.id, n]));
await page.goto(`${base}/processes/${flavours.id}`); await page.waitForSelector(".tg-node.is-frame");
const frame = (name) => page.locator(".tg-node.is-frame", { hasText: name });
assert.equal(await page.locator(".tg-node.is-frame").count(), 3);
assert.equal(await frame("On note").locator("rect.shape.dotted").count(), 1, "an event sub-process has a dotted border");
assert.match(await frame("On note").innerText(), /event sub-process/);
assert.equal(await frame("Booking").locator("rect.frame-inner").count(), 1, "a transaction has a double border");
assert.equal(await frame("Investigate").locator(".mark-tilde").count(), 0);
assert.equal(await page.locator(".tg-node.kind-bpmn-startEvent circle.dashed").count(), 1, "a start event that does not interrupt is dashed");
assert.equal(await node("Give up").locator(".glyph-cross").count(), 1, "the cancel end event carries the cross");
assert.equal(await node("Cancelled").locator(".glyph-cross").count(), 1);
await page.waitForTimeout(1200);
assert.equal((await api(`/processes/${flavours.id}`)).version, flavours.version, "opening it changes nothing");
await shot("29-flavours-editor");
// The start event of the event sub-process: what starts it, and whether it interrupts.
await page.locator(".tg-node.kind-bpmn-startEvent:has(circle.dashed)").click();
assert.match(await page.locator(".bpmn-fields").first().innerText(), /Starts the event sub-process\s+On note/);
const interrupts = page.locator(".check-field", { hasText: "Interrupts: ends everything else" }).locator("input");
assert.equal(await interrupts.isChecked(), false);
// Switch the plain sub-process to ad-hoc and give it a completion condition.
await frame("Investigate").click({ position: { x: 70, y: 14 } });
const flavourSelect = page.locator(".field", { hasText: "Kind of sub-process" }).locator("select");
assert.equal(await flavourSelect.inputValue(), "plain");
await flavourSelect.selectOption("adhoc");
await page.locator(".field", { hasText: "Complete when" }).locator("input").fill("solved = true");
await page.waitForSelector(".save-saved");
let fl = await flavourNodes();
assert.deepEqual(fl.dig.data, { ad_hoc: true, completion_condition: "solved = true" }, "the ad-hoc settings were saved");
assert.equal(await frame("Investigate").locator(".mark-tilde").count(), 1, "an ad-hoc sub-process carries the tilde");
assert.deepEqual((await api(`/processes/${flavours.id}`)).warnings, []);
await shot("30-flavours-adhoc");
// A complex gate from the palette, with its rule.
await page.locator(".pane, .react-flow__pane").first().click({ position: { x: 30, y: 30 } });
await page.locator(".palette-item", { hasText: "Complex gate" }).click();
await page.waitForSelector(".tg-node.kind-bpmn-complexGateway");
assert.equal(await page.locator(".tg-node.kind-bpmn-complexGateway path.marker").count(), 1, "the asterisk");
await page.locator(".field", { hasText: "Fire when this many paths arrived" }).locator("input").fill("2");
await page.waitForSelector(".save-saved");
fl = await flavourNodes();
const complex = Object.values(fl).find((n) => n.kind === "bpmn:complexGateway");
assert.equal(complex?.data?.activation_count, 2, "the complex gate and its rule reached the server");
await shot("31-complex-gate");
await page.locator(".tg-node.kind-bpmn-complexGateway").click();
await page.keyboard.press("Delete");
await page.waitForFunction(() => !document.querySelector(".tg-node.kind-bpmn-complexGateway"));
await page.waitForSelector(".save-saved");

// An item in it: what can start, and the steps of the ad-hoc sub-process started from the page.
const flItem = (await post("/items", { process_id: flavours.id, name: "ui-flavours-1" })).id;
await page.goto(`${base}/items/${flItem}`); await page.waitForSelector(".tg-node.is-active:has-text('Book hotel')");
assert.match(await page.locator(".can-start").innerText(), /On note[\s\S]*signal\s*ui-note[\s\S]*runs beside the rest of the item/);
assert.equal(await page.locator(".tg-node.kind-bpmn-startEvent.is-armed").count(), 1, "the start event of the event sub-process is shown as listening");
await shot("32-flavours-can-start");
await post("/signals", { name: "ui-note" });
await page.waitForSelector(".tg-node.is-active:has-text('Log it')");
await post(`/items/${flItem}/states/close`, { node_id: "log" });
await post(`/items/${flItem}/states/close`, { node_id: "hotel" });
await post(`/items/${flItem}/states/close`, { node_id: "fine", outcome: "yes" });
await page.waitForSelector(".action-card.adhoc");
const adhoc = page.locator(".action-card.adhoc");
assert.match(await adhoc.innerText(), /Investigate[\s\S]*It completes when\s*solved = true/);
assert.deepEqual(await adhoc.locator(".step-list li .link").allInnerTexts(), ["Read logs", "Ask the author"]);
assert.equal(await page.locator(".inside-list").count(), 0, "the ad-hoc sub-process has its own card");
await adhoc.getByRole("button", { name: "Start Read logs" }).click();
await page.waitForSelector(".action-card:not(.adhoc):has-text('Read logs')");
await adhoc.getByRole("button", { name: "Start Read logs" }).click();
await page.waitForFunction(() => document.querySelectorAll(".action-card:not(.adhoc)").length === 2);
assert.match(await adhoc.locator(".step-list li").first().innerText(), /started 2 times/);
item = await api(`/items/${flItem}`);
assert.deepEqual(item.tracking.current.map((v) => v.node_name), ["Read logs", "Read logs"]);
assert.equal(await frame("Investigate").locator(".badge.state-inside").count(), 1);
await shot("33-adhoc-item");
// One step ends with the condition met: the other is cancelled and the item goes on.
await post(`/items/${flItem}/states/close`, { visit_id: item.tracking.current[0].id, variables: { solved: true } });
await page.waitForSelector(".title-row .pill-completed");
item = await api(`/items/${flItem}`);
assert.equal(item.tracking.nodes.logs.interrupted, 1);
assert.equal(item.tracking.nodes.finish.visits, 1);

// --- BPMN: a decision table and a script, written in the properties panel, then run
const ruleSource = `
name: UI decision
nodes:
  - { id: route, kind: "bpmn:task", name: Route, data: { task_type: businessRule } }
  - { id: lane, kind: "bpmn:exclusiveGateway", name: Lane }
  - { id: board, kind: "bpmn:task", name: Board review }
  - { id: fast, kind: "bpmn:task", name: Fast lane }
  - { id: calc, kind: "bpmn:task", name: Calculate, data: { task_type: script } }
edges:
  - { from: route, to: lane }
  - { from: lane, to: board, name: board, condition: "route.lane = 'board'" }
  - { from: lane, to: fast, name: fast }
  - { from: board, to: calc }
`;
const rules = await post("/processes", { source: ruleSource });
assert.ok(rules.id, JSON.stringify(rules));
await page.goto(`${base}/processes/${rules.id}`); await page.waitForSelector(".tg-node");
await node("Route").click();
await page.getByRole("button", { name: "Add a decision table" }).click();
const table = page.locator(".decision-table");
await table.getByLabel("Input 1", { exact: true }).fill("risk");
await table.getByLabel("Output 1", { exact: true }).fill("lane");
await table.getByLabel("Rule 1, test 1").fill("> 7");
await table.getByLabel("Rule 1, value 1").fill("'board'");
await page.getByRole("button", { name: "Add rule" }).click();
await table.getByLabel("Rule 2, value 1").fill("'fast'");
await page.waitForSelector(".save-saved");
let ruleProc = await api(`/processes/${rules.id}`);
assert.deepEqual(ruleProc.graph.nodes.find((n) => n.id === "route").data.decision, {
  hit_policy: "first",
  inputs: ["risk"],
  outputs: ["lane"],
  rules: [{ when: ["> 7"], then: ["'board'"] }, { when: ["-"], then: ["'fast'"] }],
});
assert.equal(ruleProc.resolved.route.performer, "engine");
assert.deepEqual(ruleProc.warnings, []);
assert.equal(await node("Route").locator(".performer-engine").count(), 1, "a task with a decision table is marked as done by the engine");
await shot("34-decision-editor");
// The script task: a script a worker runs.
await node("Calculate").click();
await page.locator(".field", { hasText: "The script" }).locator("select").selectOption("worker");
await page.locator(".field:has(> span:text-is('Language')) select").selectOption("sh");
await page.locator(".run-fields textarea").first().fill(`echo '{"total": 13}' > "$TG_OUTPUT"`);
await page.locator(".field", { hasText: "Time limit" }).locator("input").fill("30s");
await page.waitForSelector(".save-saved");
ruleProc = await api(`/processes/${rules.id}`);
const calc = ruleProc.graph.nodes.find((n) => n.id === "calc");
assert.equal(calc.data.script_format, "sh");
assert.match(calc.data.script, /TG_OUTPUT/);
assert.deepEqual(calc.run, { timeout: "30s" }, "the run settings of a script need no command");
assert.equal(ruleProc.resolved.calc.performer, "worker");
assert.equal(await node("Calculate").locator(".performer-worker").count(), 1);
assert.deepEqual(ruleProc.warnings, []);
await shot("35-script-fields");
await page.reload(); await page.waitForSelector(".tg-node");
await node("Calculate").click();
assert.match(await page.locator(".run-fields textarea").first().inputValue(), /TG_OUTPUT/, "the script is still there after a reload");
// The table routes items, and the worker runs the script.
const risky = (await post("/items", { process_id: rules.id, name: "ui-risky", variables: { risk: 9 } })).id;
const calm = (await post("/items", { process_id: rules.id, name: "ui-calm", variables: { risk: 2 } })).id;
assert.deepEqual((await api(`/items/${calm}`)).tracking.current.map((v) => v.node_name), ["Fast lane"]);
item = await api(`/items/${risky}`);
assert.deepEqual(item.tracking.current.map((v) => v.node_name), ["Board review"]);
assert.equal(item.variables.route.lane, "board");
await post(`/items/${risky}/states/close`, { node_id: "board" });
await page.goto(`${base}/items/${risky}`); await page.waitForSelector(".tg-node");
await page.waitForSelector(".title-row .pill-completed", { timeout: 30_000 });
item = await api(`/items/${risky}`);
assert.equal(item.variables.total, 13, "what the script wrote became a variable");
assert.equal(item.variables.calc.ok, true);
await node("Calculate").click();
assert.match(await page.locator(".command-box pre").innerText(), /TG_OUTPUT/);
await shot("36-script-item");

// --- a process that starts on a condition, through the Send dialog
const heat = await post("/processes", {
  source: `
name: UI heat alarm
nodes:
  - { id: hot, kind: "bpmn:startEvent", name: Too hot, data: { event_type: conditional, condition: "temperature > 30" } }
  - { id: cool, kind: "bpmn:task", name: Cool down }
edges:
  - { from: hot, to: cool }
`,
});
assert.deepEqual(heat.warnings, []);
await page.goto(base + "/"); await page.waitForSelector(".table");
await page.getByRole("button", { name: /Send message or signal/ }).click();
const offer = page.getByRole("dialog");
assert.equal(await offer.getByLabel("Keep for").count(), 1, "a message can be kept");
await offer.getByRole("button", { name: "Condition", exact: true }).click();
await offer.getByLabel("Variables").fill('{"temperature": 20}');
await offer.getByRole("button", { name: "Send" }).click();
await offer.locator(".delivery.none").waitFor();
await offer.getByLabel("Item name").fill("ui-room-4");
await offer.getByLabel("Variables").fill('{"temperature": 35}');
await offer.getByRole("button", { name: "Send" }).click();
await offer.locator(".delivery.ok").waitFor();
// Another process of this run may start on the same condition; ours is among those listed.
assert.match(await offer.locator(".delivery.ok").innerText(), /ui-room-4\s+in\s+UI heat alarm/);
await shot("37-condition-start");
await offer.getByRole("button", { name: "Close" }).first().click();

// --- events with several definitions, cron timers: set in the properties panel, read back over the API
const field = (label, within = page) => within.locator(`.field:has(> span:text-is('${label}'))`);
const nodesOf = async (id) => Object.fromEntries((await api(`/processes/${id}`)).graph.nodes.map((n) => [n.id, n]));
const several = await post("/processes", {
  source: `
name: UI several
nodes:
  - { id: begin, kind: "bpmn:startEvent" }
  - { id: wait, kind: "bpmn:intermediateEvent", name: Wait, data: { event_type: message, message: go } }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: nudge, kind: "bpmn:boundaryEvent", name: Nudge, attached_to: work, data: { event_type: timer, duration: 1h, interrupting: false } }
  - { id: noted, kind: "bpmn:task", name: Noted }
  - { id: finish, kind: "bpmn:endEvent", name: Finish }
edges:
  - { from: begin, to: wait }
  - { from: wait, to: work }
  - { from: nudge, to: noted }
  - { from: noted, to: finish }
  - { from: work, to: finish }
`,
});
assert.deepEqual(several.warnings, []);
await page.goto(`${base}/processes/${several.id}`); await page.waitForSelector(".tg-node");
await node("Wait").click();
await field("Event type").locator("select").selectOption("multiple");
const definition = (n) => page.locator(`.definition[aria-label='Definition ${n}']`);
await definition(2).waitFor();
assert.equal(await field("Message name", definition(1)).locator("input").inputValue(), "go", "what the event was about became its first definition");
assert.equal(await definition(2).locator("select").first().inputValue(), "timer");
await field("Duration", definition(2)).locator("input").fill("2h");
await page.getByRole("button", { name: "Add a definition" }).click();
assert.equal(await definition(3).locator("select").first().inputValue(), "signal");
await field("Signal name", definition(3)).locator("input").fill("ping");
await page.locator(".check-field", { hasText: "Needs all of them" }).locator("input").check();
await page.waitForSelector(".save-saved");
let sv = await nodesOf(several.id);
assert.deepEqual(sv.wait.data, {
  events: [{ event_type: "message", message: "go" }, { event_type: "timer", duration: "2h" }, { event_type: "signal", signal: "ping" }],
  parallel: true,
});
assert.equal(await node("Wait").locator(".glyph-parallel").count(), 1, "a parallel multiple event carries the open plus");
assert.match(await node("Wait").innerText(), /message go and timer 2h and signal ping/);
await page.locator(".check-field", { hasText: "Needs all of them" }).locator("input").uncheck();
await page.getByRole("button", { name: "Remove definition 2" }).click();
await page.waitForSelector(".save-saved");
sv = await nodesOf(several.id);
assert.deepEqual(sv.wait.data, { events: [{ event_type: "message", message: "go" }, { event_type: "signal", signal: "ping" }] });
assert.equal(await node("Wait").locator(".glyph-multiple").count(), 1, "a multiple event carries the pentagon");
assert.match(await node("Wait").innerText(), /message go, signal ping/);
let severalProc = await api(`/processes/${several.id}`);
assert.deepEqual([severalProc.warnings, severalProc.resolved.wait.performer], [[], "event"]);
// A cron expression on the boundary timer.
await node("Nudge").click();
await field("Fires").locator("select").selectOption("cycle");
assert.match(await field("Cycle").innerText(), /cron expression, in UTC[\s\S]*@daily/);
await field("Cycle").locator("input").fill("0 0 9 ? * MON-FRI");
await page.waitForSelector(".save-saved");
severalProc = await api(`/processes/${several.id}`);
assert.deepEqual(severalProc.graph.nodes.find((n) => n.id === "nudge").data, { event_type: "timer", interrupting: false, cycle: "0 0 9 ? * MON-FRI" });
assert.deepEqual(severalProc.warnings, [], "the engine reads the cron expression");
assert.match(await node("Nudge").innerText(), /every 0 0 9 \? \* MON-FRI/);
// An end event that throws two things, then back to one.
await node("Finish").click();
await field("Event type").locator("select").selectOption("multiple");
await field("Message name", definition(1)).locator("input").fill("report");
await field("Signal name", definition(2)).locator("input").fill("finished");
assert.equal(await page.locator(".check-field", { hasText: "Needs all of them" }).count(), 0, "an event that throws throws them all");
await page.waitForSelector(".save-saved");
sv = await nodesOf(several.id);
assert.deepEqual(sv.finish.data, { events: [{ event_type: "message", message: "report" }, { event_type: "signal", signal: "finished" }] });
assert.equal(await node("Finish").locator(".glyph-multiple.filled").count(), 1);
await shot("38-several-events");
await field("Event type").locator("select").selectOption("signal");
await page.waitForSelector(".save-saved");
assert.deepEqual((await nodesOf(several.id)).finish.data, { event_type: "signal", signal: "finished" }, "back to one definition: the one of that type is kept");
await field("Event type").locator("select").selectOption("multiple");
await page.waitForSelector(".save-saved");

// --- items created by a receive task or an event-based gate
const waysIn = await post("/processes", {
  source: `
name: UI ways in
nodes:
  - { id: gate, kind: "bpmn:eventBasedGateway", name: How it comes }
  - { id: by_mail, kind: "bpmn:intermediateEvent", name: By mail, data: { event_type: message, message: ui-mail } }
  - { id: by_form, kind: "bpmn:intermediateEvent", name: By form, data: { event_type: message, message: ui-form, correlation_key: "\${item.name}" } }
  - { id: read, kind: "bpmn:task", name: Read }
  - { id: file, kind: "bpmn:task", name: File }
  - { id: receive, kind: "bpmn:task", name: Receive claim, data: { task_type: receive, message: ui-claim } }
  - { id: assess, kind: "bpmn:task", name: Assess }
edges:
  - { from: gate, to: by_mail }
  - { from: gate, to: by_form }
  - { from: by_mail, to: read }
  - { from: by_form, to: file }
  - { from: receive, to: assess }
`,
});
assert.ok(waysIn.id, JSON.stringify(waysIn));
await page.goto(`${base}/processes/${waysIn.id}`); await page.waitForSelector(".tg-node");
assert.equal(await node("How it comes").locator(".gate-inner-ring").count(), 1);
await node("How it comes").click();
await field("Waits for").locator("select").selectOption("parallel");
await page.locator(".check-field", { hasText: "Creates the item" }).locator("input").check();
await page.waitForSelector(".save-saved");
let wi = await nodesOf(waysIn.id);
assert.deepEqual(wi.gate.data, { event_gate_type: "parallel", instantiate: true });
assert.deepEqual([await node("How it comes").locator(".gate-all").count(), await node("How it comes").locator(".gate-inner-ring").count()], [1, 0], "one ring and the plus");
assert.match(await node("How it comes").locator(".badge.auto").innerText(), /all/);
await node("Receive claim").click();
await page.locator(".check-field", { hasText: "Creates the item" }).locator("input").check();
await page.waitForSelector(".save-saved");
wi = await nodesOf(waysIn.id);
assert.deepEqual(wi.receive.data, { task_type: "receive", message: "ui-claim", instantiate: true });
assert.match(await node("Receive claim").innerText(), /receive task · start/);
await shot("39-ways-in");
// The first event is remembered; the second for the same key creates the item, which takes both
// paths. A claim creates one at the receive task.
const mailed = await post("/messages", { name: "ui-mail", key: "ui-letter" });
assert.deepEqual([mailed.started, mailed.remembered.map((r) => [r.node_name, r.arrived, r.of])], [[], [["How it comes", 1, 2]]]);
const letter = (await post("/messages", { name: "ui-form", key: "ui-letter", item_name: "ui-letter" })).started[0].item_id;
await page.goto(`${base}/items/${letter}`); await page.waitForSelector(".tg-node.is-active:has-text('Read')");
await page.waitForSelector(".tg-node.is-active:has-text('File')");
item = await api(`/items/${letter}`);
assert.deepEqual(item.tracking.current.map((v) => v.node_name).sort(), ["File", "Read"]);
const claim = (await post("/messages", { name: "ui-claim", item_name: "ui-claim-1" })).started[0].item_id;
assert.deepEqual((await api(`/items/${claim}`)).tracking.current.map((v) => v.node_name), ["Assess"]);

// --- a condition in a scripting language: chosen on the flow, evaluated by the worker
const scriptedGate = await post("/processes", {
  source: `
name: UI scripted gate
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: gate, kind: "bpmn:exclusiveGateway", name: "How big?" }
  - { id: big, kind: "bpmn:task", name: Big }
  - { id: small, kind: "bpmn:task", name: Small }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: gate }
  - { id: to_big, from: gate, to: big, name: big, condition: "amount > 100" }
  - { id: to_small, from: gate, to: small, name: small }
  - { from: big, to: end }
  - { from: small, to: end }
`,
});
assert.deepEqual(scriptedGate.warnings, []);
await page.goto(`${base}/processes/${scriptedGate.id}`); await page.waitForSelector(".tg-node");
await page.locator(".tg-edge-label", { hasText: "amount > 100" }).click();
const language = page.getByLabel("Condition language");
assert.equal(await language.inputValue(), "");
await language.selectOption("javascript");
assert.match(await field("Condition language").innerText(), /A worker evaluates it \(with node\)/);
await field("Condition").locator("input").fill("amount > 100 && tags.includes('x')");
await page.waitForSelector(".save-saved");
let sg = await api(`/processes/${scriptedGate.id}`);
const toBig = sg.graph.edges.find((e) => e.id === "to_big");
assert.deepEqual([toBig.condition, toBig.data], ["amount > 100 && tags.includes('x')", { language: "javascript" }]);
assert.deepEqual([sg.warnings, sg.resolved.gate.performer], [[], "worker"]);
assert.equal(await node("How big?").locator(".badge.gate-worker").count(), 1, "the gate is marked as decided with a worker's help");
await shot("40-condition-language");
// The built-in worker runs node on the conditions; the gate then takes the flow.
const bigOne = (await post("/items", { process_id: scriptedGate.id, name: "ui-big", variables: { amount: 250, tags: ["x"] } })).id;
await page.goto(`${base}/items/${bigOne}`); await page.waitForSelector(".tg-node");
await page.waitForSelector(".tg-node.is-active.kind-bpmn-task:has-text('Big')", { timeout: 30_000 });
item = await api(`/items/${bigOne}`);
assert.deepEqual([item.tracking.jobs.gate.status, item.variables.gate, item.variables.to_big], ["succeeded", undefined, undefined], "the verdicts are not variables");
// A condition that cannot be evaluated (a variable it names is missing): a person retries or decides.
const unclear = (await post("/items", { process_id: scriptedGate.id, name: "ui-unclear" })).id;
await page.goto(`${base}/items/${unclear}`); await page.waitForSelector(".tg-node");
await page.waitForSelector(".action-card:has-text('could not be evaluated')", { timeout: 30_000 });
assert.match(await card("How big?").innerText(), /The conditions on its flows could not be evaluated: retry, or pick the outcome by hand/);
assert.equal(await card("How big?").getByRole("button", { name: "Retry" }).count(), 1);
assert.equal(await card("How big?").getByRole("button", { name: "Passed" }).count(), 0, "a gate has no result to record");
await shot("41-condition-failed");
await card("How big?").getByRole("button", { name: /^small → Small/ }).click();
await page.waitForSelector(".tg-node.is-active.kind-bpmn-task:has-text('Small')");
assert.equal((await api(`/items/${unclear}`)).variables.gate, undefined);

// --- what the engine works out itself: a FEEL script, and a decision named from a DMN file
const engineTasks = await post("/processes", {
  source: `
name: UI engine tasks
nodes:
  - { id: calc, kind: "bpmn:task", name: Work out, data: { task_type: script } }
  - { id: rule, kind: "bpmn:task", name: Decide, data: { task_type: businessRule } }
edges:
  - { from: calc, to: rule }
`,
});
await page.goto(`${base}/processes/${engineTasks.id}`); await page.waitForSelector(".tg-node");
await node("Work out").click();
await field("The script").locator("select").selectOption("feel");
await page.getByRole("textbox", { name: "FEEL expression" }).fill("sum(prices) * 1.2");
await field("Result variable").locator("input").fill("total");
await node("Decide").click();
await field("Decision from a DMN file").locator("input").fill("discount");
await field("Result variable").locator("input").fill("offer");
await field("Keep the result as").locator("select").selectOption("singleEntry");
await page.waitForSelector(".save-saved");
const et = await nodesOf(engineTasks.id);
assert.deepEqual(et.calc.data, { task_type: "script", script_format: "feel", script: "sum(prices) * 1.2", result_variable: "total" });
assert.deepEqual(et.rule.data, { task_type: "businessRule", decision_ref: "discount", result_variable: "offer", map_decision_result: "singleEntry" });
assert.equal(await node("Work out").locator(".performer-engine").count(), 1);
assert.equal(await node("Decide").locator(".performer-engine").count(), 1);
assert.equal(await page.locator(".field", { hasText: "Performed by" }).count(), 0, "a task the engine decides has no performer to choose");
await shot("42-feel-and-decision-ref");
await page.reload(); await page.waitForSelector(".tg-node");
await node("Work out").click();
assert.equal(await field("The script").locator("select").inputValue(), "feel");
assert.equal(await page.getByRole("textbox", { name: "FEEL expression" }).inputValue(), "sum(prices) * 1.2");

// --- an event sub-process started by hand from the item page
const byHand = await post("/processes", {
  source: `
name: UI by hand
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: on_help, kind: "bpmn:subProcess", name: Help, data: { triggered_by_event: true } }
  - id: h_start
    kind: "bpmn:startEvent"
    parent: on_help
    data: { interrupting: false, events: [ { event_type: signal, signal: ui-help }, { event_type: message, message: ui-assist } ] }
  - { id: assist, kind: "bpmn:task", name: Assist, parent: on_help }
  - { id: on_stop, kind: "bpmn:subProcess", name: Stop, data: { triggered_by_event: true } }
  - { id: s_start, kind: "bpmn:startEvent", parent: on_stop, data: { event_type: timer, duration: P1D } }
  - { id: wrap_up, kind: "bpmn:task", name: Wrap up, parent: on_stop }
  - { id: end, kind: "bpmn:endEvent" }
  - { id: h_end, kind: "bpmn:endEvent", parent: on_help }
  - { id: s_end, kind: "bpmn:endEvent", parent: on_stop }
edges:
  - { from: start, to: work }
  - { from: work, to: end }
  - { from: h_start, to: assist }
  - { from: assist, to: h_end }
  - { from: s_start, to: wrap_up }
  - { from: wrap_up, to: s_end }
`,
});
assert.deepEqual(byHand.warnings, []);
const handItem = (await post("/items", { process_id: byHand.id, name: "ui-by-hand" })).id;
await page.goto(`${base}/items/${handItem}`); await page.waitForSelector(".tg-node.is-active:has-text('Work')");
assert.match(await page.locator(".can-start").innerText(), /Help[\s\S]*on signal ui-help, message ui-assist[\s\S]*runs beside the rest of the item/);
await page.getByRole("button", { name: "Start Help" }).click();
await page.waitForSelector(".action-card:has-text('Assist')");
await page.getByRole("button", { name: "Start Help" }).click();
await page.waitForFunction(() => [...document.querySelectorAll(".action-card")].filter((c) => c.textContent.includes("Assist")).length === 2);
item = await api(`/items/${handItem}`);
assert.deepEqual(item.tracking.current.map((v) => v.node_name).sort(), ["Assist", "Assist", "Work"]);
const handHistory = await api(`/items/${handItem}/history`);
assert.deepEqual(
  handHistory.visits.filter((v) => v.node_id === "on_help").map((v) => [v.started_by, v.start_actor]),
  [["manual", "pl-gui"], ["manual", "pl-gui"]],
  "who started it is recorded",
);
await shot("43-event-sub-by-hand");
// The interrupting one takes the item over (the confirmation is accepted).
await page.getByRole("button", { name: "Start Stop" }).click();
await page.waitForSelector(".tg-node.is-active:has-text('Wrap up')");
item = await api(`/items/${handItem}`);
assert.deepEqual([item.tracking.current.map((v) => v.node_name), item.tracking.event_subs], [["Wrap up"], []]);
assert.equal(await page.locator(".can-start").count(), 0);

// --- a transaction cancelled from the item page: its cancel boundary event taken by hand
const booking = (await post("/items", { process_id: flavours.id, name: "ui-flavours-2" })).id;
await post(`/items/${booking}/states/close`, { node_id: "hotel" });
await page.goto(`${base}/items/${booking}`); await page.waitForSelector(".tg-node.is-active:has-text('All fine?')");
assert.match(await page.locator(".inside-list").innerText(), /Booking[\s\S]*Cancelled/);
await page.locator(".inside-list").getByRole("button", { name: /Cancelled/ }).click();
// What was completed inside is undone first: the compensation action waits for its person.
await page.waitForSelector(".tg-node.is-active:has-text('Cancel hotel')");
item = await api(`/items/${booking}`);
assert.deepEqual(item.tracking.current.map((v) => v.node_name), ["Cancel hotel"]);
assert.equal(item.tracking.nodes.fine.interrupted, 1, "what still ran in the transaction was stopped");
assert.doesNotMatch(await page.locator(".inside-list").innerText(), /Cancelled/, "while the work is undone, the cancel event is no longer offered");
await shot("44-transaction-cancel");
await card("Cancel hotel").getByRole("button", { name: /^Close/ }).click();
await page.waitForSelector(".tg-node.is-active:has-text('Apologise')");
item = await api(`/items/${booking}`);
assert.deepEqual(item.tracking.current.map((v) => v.node_name), ["Apologise"]);
assert.deepEqual([item.tracking.nodes.booking.interrupted, item.tracking.nodes.cancelled.visits], [1, 1], "the item left by the cancel boundary event");

// --- the complex gate dragged from the palette onto the canvas (a real drag, not a click)
await page.goto(`${base}/processes/${flavours.id}`); await page.waitForSelector(".tg-node.is-frame");
const pane = page.locator(".react-flow__pane").first();
const paneBox = await pane.boundingBox();
const drop = { x: Math.round(paneBox.width * 0.72), y: Math.round(paneBox.height * 0.86) };
await page.locator(".palette-item", { hasText: "Complex gate" }).dragTo(pane, { targetPosition: drop });
await page.waitForSelector(".tg-node.kind-bpmn-complexGateway");
await page.waitForSelector(".save-saved");
const dropped = await page.locator(".tg-node.kind-bpmn-complexGateway").boundingBox();
const [dx, dy] = [dropped.x + dropped.width / 2 - (paneBox.x + drop.x), dropped.y + dropped.height / 2 - (paneBox.y + drop.y)];
assert.ok(Math.abs(dx) <= 12 && Math.abs(dy) <= 12, `the gate lies where it was dropped (off by ${dx}, ${dy})`);
assert.equal(Object.values(await flavourNodes()).filter((n) => n.kind === "bpmn:complexGateway").length, 1, "the dropped gate reached the server");
await shot("45-complex-gate-dragged");
// Auto layout sends a line around what is in its way (data.detour): in the change-review example the
// "light" flow runs under the ad-hoc frame. Moving one of its ends by hand drops that detour.
const reviewTpl = (await api("/templates")).templates.find((t) => t.name.startsWith("Change review"));
const review = await post(`/templates/${reviewTpl.id}/processes`, { name: "UI change review" });
const detours = async () => (await api(`/processes/${review.id}`)).graph.edges.filter((e) => e.data?.detour !== undefined);
const sentAround = await detours();
assert.ok(sentAround.length >= 1, "the layout sent at least one line around something");
await page.goto(`${base}/processes/${review.id}`); await page.waitForSelector(".tg-node.is-frame");
const moving = review.graph.nodes.find((n) => n.id === sentAround[0].source);
await drag(page.locator(".tg-node", { hasText: moving.name }).first(), 30, 40);
const still = await detours();
assert.ok(!still.some((e) => e.id === sentAround[0].id), "the detour went when its end was moved");
assert.equal(still.length, sentAround.filter((e) => e.source !== moving.id && e.target !== moving.id).length, "lines that were not touched keep theirs");
await shot("45b-detour-dropped");

// --- an ad-hoc sub-process that starts some of its steps by itself (data.activate)
const digging = await post("/processes", {
  source: `
name: UI ad-hoc start
nodes:
  - { id: dig, kind: "bpmn:subProcess", name: Dig, data: { ad_hoc: true } }
  - { id: logs, kind: "bpmn:task", name: Read logs, parent: dig }
  - { id: ask, kind: "bpmn:task", name: Ask around, parent: dig }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: dig, to: after }
`,
});
await page.goto(`${base}/processes/${digging.id}`); await page.waitForSelector(".tg-node.is-frame");
await frame("Dig").click({ position: { x: 70, y: 14 } });
await field("Start with").locator("input").fill("first_steps");
await page.waitForSelector(".save-saved");
assert.deepEqual((await nodesOf(digging.id)).dig.data, { ad_hoc: true, activate: "first_steps" });
const dug = (await post("/items", { process_id: digging.id, name: "ui-dig", variables: { first_steps: ["ask", "logs"] } })).id;
await page.goto(`${base}/items/${dug}`); await page.waitForSelector(".action-card.adhoc");
assert.deepEqual((await api(`/items/${dug}`)).tracking.current.map((v) => v.node_name).sort(), ["Ask around", "Read logs"]);
assert.deepEqual(await page.locator(".action-card.adhoc .step-list li .muted").allInnerTexts(), ["started 1 time", "started 1 time"]);
await shot("46-adhoc-activate");
// Without the variable the sub-process says what is wrong instead of starting nothing silently.
const undug = (await post("/items", { process_id: digging.id, name: "ui-dig-2" })).id;
assert.match(JSON.stringify((await api(`/items/${undug}`)).tracking.problems), /steps to start in 'Dig' could not be worked out/);

// --- a decision table with two inputs and two outputs, edited in the grid
const wide = await post("/processes", {
  source: `
name: UI wide decision
nodes:
  - { id: price, kind: "bpmn:task", name: Price, data: { task_type: businessRule } }
  - { id: done, kind: "bpmn:endEvent", name: Done }
edges:
  - { from: price, to: done }
`,
});
await page.goto(`${base}/processes/${wide.id}`); await page.waitForSelector(".tg-node");
await node("Price").click();
await page.getByRole("button", { name: "Add a decision table" }).click();
const grid = page.locator(".decision-table");
await page.getByRole("button", { name: "Add input" }).click();
await page.getByRole("button", { name: "Add output" }).click();
await page.getByRole("button", { name: "Add rule" }).click();
await page.getByRole("button", { name: "Add rule" }).click();
const cells = {
  "Input 1": "tier", "Input 2": "amount", "Output 1": "discount", "Output 2": "approver",
  "Rule 1, test 1": "'gold'", "Rule 1, test 2": ">= 100", "Rule 1, value 1": "0.2", "Rule 1, value 2": "'lead'",
  "Rule 2, test 1": "'gold'", "Rule 2, value 1": "0.1", "Rule 2, value 2": "'nobody'",
  "Rule 3, value 1": "0", "Rule 3, value 2": "'nobody'",
};
for (const [label, value] of Object.entries(cells)) await grid.getByLabel(label, { exact: true }).fill(value);
await page.waitForSelector(".save-saved");
const wideProc = await api(`/processes/${wide.id}`);
assert.deepEqual(wideProc.graph.nodes.find((n) => n.id === "price").data.decision, {
  hit_policy: "first",
  inputs: ["tier", "amount"],
  outputs: ["discount", "approver"],
  rules: [
    { when: ["'gold'", ">= 100"], then: ["0.2", "'lead'"] },
    { when: ["'gold'", "-"], then: ["0.1", "'nobody'"] },
    { when: ["-", "-"], then: ["0", "'nobody'"] },
  ],
});
assert.deepEqual(wideProc.warnings, []);
await shot("47-wide-decision");
await page.reload(); await page.waitForSelector(".tg-node");
await node("Price").click();
assert.equal(await page.locator(".decision-table").getByLabel("Rule 1, test 2", { exact: true }).inputValue(), ">= 100", "the grid shows the same after a reload");
const priced = async (name, variables) => (await api(`/items/${(await post("/items", { process_id: wide.id, name, variables })).id}`)).variables.price;
const [gold, small, silver] = [await priced("ui-gold", { tier: "gold", amount: 150 }), await priced("ui-gold-small", { tier: "gold", amount: 5 }), await priced("ui-silver", { tier: "silver", amount: 500 })];
assert.deepEqual([gold.discount, gold.approver, small.discount, silver.discount, silver.approver], [0.2, "lead", 0.1, 0, "nobody"]);

// --- decisions from a DMN file: imported on the Decisions page, tried out, named by a business-rule task
// (The seed holds the dinner example already: importing the same file again replaces it.)
const dinnerFile = fileURLToPath(new URL("../examples/dinner.dmn", import.meta.url));
const seeded = (await api("/decisions")).decisions;
const seededDinner = seeded.find((f) => f.key === "dinner");
assert.ok(seededDinner, "the seed holds the dinner example");
await page.goto(`${base}/decisions`); await page.waitForSelector(".page h1:has-text('Decisions')");
const dinner = page.locator(".decision-file", { has: page.locator(".card-meta code", { hasText: /^dinner$/ }) });
await dinner.waitFor();
await page.getByLabel("DMN file").setInputFiles(dinnerFile);
await page.locator(".imported-note").waitFor();
assert.match(await page.locator(".imported-note").innerText(), new RegExp(`was imported \\(version ${seededDinner.version + 1}\\): 3 decisions`));
assert.equal(await page.locator(".decision-file").count(), seeded.length, "the same file again replaces the earlier version");
assert.match(await dinner.innerText(), new RegExp(`version ${seededDinner.version + 1}`));
assert.deepEqual(await dinner.locator(".decision-row .link").allInnerTexts(), ["Dish", "Beverages", "Price per guest"]);
const decisionRow = (name) => dinner.locator(".decision-list > li", { has: page.locator(".decision-row .link", { hasText: name }) });
assert.match(await decisionRow("Beverages").innerText(), /decision table[\s\S]*reads guestsWithChildren[\s\S]*requires Dish/);
await decisionRow("Beverages").locator(".decision-row .link").click();
await decisionRow("Beverages").locator(".decision-table.read-only").waitFor();
assert.match(await decisionRow("Beverages").locator(".decision-body").innerText(), /Collect: all matching rules[\s\S]*Dish[\s\S]*guestsWithChildren[\s\S]*"Apple Juice"/);
const tryWith = page.getByLabel("Variables for Beverages");
assert.deepEqual(Object.keys(JSON.parse(await tryWith.inputValue())).sort(), ["guestCount", "guestsWithChildren", "season"], "the form names every input, also those of the decisions it requires");
await tryWith.fill('{ "season": "Fall", "guestCount": 4, "guestsWithChildren": true }');
await page.getByRole("button", { name: "Evaluate Beverages" }).click();
const tried = page.getByLabel("Result of Beverages").locator("pre");
await tried.waitFor();
assert.deepEqual(JSON.parse(await tried.innerText()), ["Aecht Schlenkerla Rauchbier", "Apple Juice", "Water"]);
await shot("52-decisions");
// A decision that is an expression; and what cannot be decided is said.
await decisionRow("Price per guest").locator(".decision-row .link").click();
assert.match(await decisionRow("Price per guest").locator(".decision-body pre").first().innerText(), /if Dish = "Stew" then 12/);
const stored = (await api("/decisions")).decisions.find((f) => f.key === "dinner");
assert.deepEqual([stored.version, stored.decisions.map((d) => d.id)], [seededDinner.version + 1, ["dish", "beverages", "price"]]);
// The business-rule task of an earlier process named a decision nobody holds; now it picks one that is stored.
await page.goto(`${base}/processes/${engineTasks.id}`); await page.waitForSelector(".tg-node");
await node("Decide").click();
assert.match(await page.locator(".props .hint.danger").innerText(), /No imported DMN file holds a decision 'discount'[\s\S]*Dish, Beverages, Price per guest/);
assert.ok((await page.locator(".props datalist option").count()) >= 3, "the stored decisions are offered");
await field("Decision from a DMN file").locator("input").fill("Dish");
await page.waitForSelector(".save-saved");
assert.equal(await page.locator(".props .hint.danger").count(), 0);
const named = await api(`/processes/${engineTasks.id}`);
assert.equal(named.graph.nodes.find((n) => n.id === "rule").data.decision_ref, "Dish");
assert.deepEqual([named.resolved.calc.performer, named.resolved.rule.performer], ["engine", "engine"]);
assert.ok(!named.warnings.some((w) => w.includes("names the decision")), JSON.stringify(named.warnings));
await shot("53-decision-ref");
// The engine works out the FEEL script and evaluates the stored decision.
const dined = await api(`/items/${(await post("/items", { process_id: engineTasks.id, name: "ui-dinner", variables: { prices: [10, 20], season: "Fall", guestCount: 4 } })).id}`);
assert.ok(Math.abs(dined.variables.total - 36) < 1e-9, `the FEEL script gave ${dined.variables.total}`);
assert.equal(dined.variables.offer, "Spareribs", "the decision of the DMN file gave the dish");
// Deleting the file: the task then says what it misses.
await page.goto(`${base}/decisions`); await dinner.waitFor();
await dinner.getByRole("button", { name: /^Delete / }).click();
await dinner.waitFor({ state: "detached" });
if (seeded.length === 1) assert.match(await page.locator(".empty").innerText(), /No DMN file has been imported yet/);
assert.ok(!(await api("/decisions")).decisions.some((f) => f.key === "dinner"));
assert.ok((await api(`/processes/${engineTasks.id}`)).warnings.some((w) => w.includes("names the decision 'Dish'")), "the process says which decision is missing");
// Pasted XML that is no DMN file is refused with the reason; then the example is put back as the seed had it.
await page.getByRole("button", { name: "Paste XML" }).click();
await page.locator(".paste-dmn textarea").fill("<definitions><decision id='x'");
await page.locator(".paste-dmn").getByRole("button", { name: "Import" }).click();
await page.locator(".error-box").first().waitFor();
assert.match(await page.locator(".page").innerText(), /the DMN file cannot be read/);
// The browser logs the refused request; that one line is expected.
assert.deepEqual(errors.splice(0).filter((e) => !/status of 400/.test(e)), []);
await page.locator(".paste-dmn textarea").fill(fs.readFileSync(dinnerFile, "utf8"));
await page.locator(".paste-dmn").getByRole("button", { name: "Import" }).click();
await dinner.waitFor();
assert.ok((await api("/decisions")).decisions.some((f) => f.key === "dinner"));

// --- lines and names are placed by the backend (process_drawing); what the browser drew is measured from the DOM
const layoutFlavours = await post("/processes", { source: `
name: UI layout flavours
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: booking, kind: "bpmn:subProcess", name: Booking, data: { transaction: true } }
  - { id: hotel, kind: "bpmn:task", name: Book hotel, parent: booking }
  - { id: hotel_c, kind: "bpmn:boundaryEvent", attached_to: hotel, data: { event_type: compensation } }
  - { id: cancel_hotel, kind: "bpmn:task", name: Cancel hotel, parent: booking, data: { for_compensation: true } }
  - { id: fine, kind: "bpmn:exclusiveGateway", name: "All fine?", parent: booking }
  - { id: booked, kind: "bpmn:endEvent", parent: booking }
  - { id: failed, kind: "bpmn:endEvent", name: Give up, parent: booking, data: { event_type: cancel } }
  - { id: cancelled, kind: "bpmn:boundaryEvent", name: Cancelled, attached_to: booking, data: { event_type: cancel } }
  - { id: dig, kind: "bpmn:subProcess", name: Investigate }
  - { id: logs, kind: "bpmn:task", name: Read logs, parent: dig }
  - { id: ask, kind: "bpmn:task", name: Ask the author, parent: dig }
  - { id: apologise, kind: "bpmn:task", name: Apologise }
  - { id: finish, kind: "bpmn:endEvent", name: Finished }
edges:
  - { from: start, to: booking }
  - { from: hotel, to: fine }
  - { from: fine, to: booked, name: "yes" }
  - { from: fine, to: failed, name: "no" }
  - { from: hotel_c, to: cancel_hotel, kind: "bpmn:association" }
  - { from: booking, to: dig }
  - { from: cancelled, to: apologise }
  - { from: dig, to: finish }
  - { from: apologise, to: finish }
` });
const layoutSeveral = await post("/processes", { source: `
name: UI layout several
nodes:
  - { id: begin, kind: "bpmn:startEvent" }
  - { id: wait, kind: "bpmn:intermediateEvent", name: Wait, data: { event_type: message, message: go } }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: nudge, kind: "bpmn:boundaryEvent", name: Nudge, attached_to: work, data: { event_type: timer, cycle: "0 0 9 ? * MON-FRI", interrupting: false } }
  - { id: noted, kind: "bpmn:task", name: Noted }
  - { id: finish, kind: "bpmn:endEvent", name: Finish }
edges:
  - { from: begin, to: wait }
  - { from: wait, to: work }
  - { from: nudge, to: noted }
  - { from: noted, to: finish }
  - { from: work, to: finish }
` });
const openDiagram = async (id) => {
  await page.goto(`${base}/processes/${id}`); await page.waitForSelector(".tg-node");
  await drawn(page);
  return api(`/processes/${id}`);
};
// Every seeded example: no flow through a node it has nothing to do with, through a name or a label; no texts on each other.
for (const t of (await api("/templates")).templates) {
  assert.deepEqual(await untidy(page, await openDiagram(t.id)), [], `'${t.name}' is drawn tidily`);
}
const boxesOf = (m, id) => m.names.filter((n) => n.id === id).map((n) => n.box);
const nodeBox = (m, id) => m.nodes.find((n) => n.id === id).box;
const lineOf = (m, p, from, to) => m.lines.find((l) => l.id === p.graph.edges.find((e) => e.source === from && e.target === to).id);
// (a) What leaves the transaction by its boundary event arrives at the end event from below: the
// name 'Finished' is written over the event, not under it where the line comes in.
const checkFinished = async (name) => {
  const p = await openDiagram(layoutFlavours.id);
  assert.deepEqual(await untidy(page, p), []);
  const m = await measure(page);
  const [end, texts, line] = [nodeBox(m, "finish"), boxesOf(m, "finish"), lineOf(m, p, "apologise", "finish")];
  assert.ok(texts.length >= 1, "the end event shows its name");
  assert.ok(Math.abs(line.pts.at(-1)[1] - end[3]) < 3 && line.pts.at(-2)[1] > end[3] - 1, "the flow arrives at the lower side of the end event");
  assert.ok(texts.every((b) => b[3] <= end[1] + 1), "the name stands over the end event");
  assert.ok(!line.pts.some((q) => texts.some((b) => q[0] >= b[0] && q[0] <= b[2] && q[1] >= b[1] && q[1] <= b[3])), "the arrow does not run over the name");
  await shot(name);
};
await checkFinished("54-finished-name");
// (b) A boundary event with a lot to say under its name ("every 0 0 9 ? * MON-FRI"), on an action whose
// flow to the end runs under it: the name is written where neither that line nor its own runs.
const checkNudge = async (name) => {
  const p = await openDiagram(layoutSeveral.id);
  assert.deepEqual(await untidy(page, p), []);
  const m = await measure(page);
  const texts = boxesOf(m, "nudge");
  assert.ok(texts.length >= 2, "the boundary event shows its name and what it waits for");
  for (const [from, to] of [["nudge", "noted"], ["work", "finish"]]) {
    const line = lineOf(m, p, from, to);
    assert.ok(!line.pts.some((q) => texts.some((b) => q[0] >= b[0] - 1 && q[0] <= b[2] + 1 && q[1] >= b[1] - 1 && q[1] <= b[3] + 1)), `the line from '${from}' does not touch the name`);
  }
  const under = lineOf(m, p, "work", "finish");
  assert.ok(Math.max(...under.pts.map((q) => q[1])) > nodeBox(m, "work")[3] + 10, "the flow to the end does run under the action");
  await shot(name);
};
await checkNudge("55-nudge-name");

// (c) A node moved by hand: its flows are led around what is now in their way, and nothing else moves.
const movedFlavours = await post("/processes", { name: "UI layout moved", source: (await api(`/processes/${layoutFlavours.id}/source?format=yaml`)).source });
let moving2 = await openDiagram(movedFlavours.id);
const placesOf = (p) => Object.fromEntries(p.graph.nodes.map((n) => [n.id, [n.position.x, n.position.y]]));
const before2 = placesOf(moving2);
{
  const m = await measure(page);
  const [from, to] = [nodeBox(m, "apologise"), nodeBox(m, "start")];
  // Under the start event, left of the transaction: the way back to the end now leads past both frames.
  await drag(page.locator(".react-flow__node[data-id='apologise']"), to[0] - from[0], to[3] + 150 * m.zoom - from[1]);
}
moving2 = await api(`/processes/${movedFlavours.id}`);
const after2 = placesOf(moving2);
assert.notDeepEqual(after2.apologise, before2.apologise, "the action was moved");
assert.ok(after2.apologise[0] < before2.booking[0], "it now lies left of the transaction");
for (const id of Object.keys(before2).filter((id) => id !== "apologise")) assert.deepEqual(after2[id], before2[id], `'${id}' stayed where it was`);
assert.deepEqual(await untidy(page, moving2), [], "after the move no flow runs through a frame");
{
  // The line really goes around: under or over the two frames, not between its ends as the crow flies.
  const m = await measure(page);
  const line = lineOf(m, moving2, "apologise", "finish");
  const frames = [nodeBox(m, "booking"), nodeBox(m, "dig")];
  assert.ok(line.pts.every((q) => !frames.some((b) => q[0] > b[0] + 3 && q[0] < b[2] - 3 && q[1] > b[1] + 3 && q[1] < b[3] - 3)), "the way to the end keeps out of both frames");
  assert.ok(line.pts.some((q) => q[0] > frames[0][0] && q[0] < frames[1][2]), "and passes them");
}
await shot("56-moved-node-led-around");
// The measuring is not withoutLines: without the backend's lines the same picture is found untidy.
await page.route("**/api/drawing", (route) => route.abort());
await page.goto(`${base}/processes/${movedFlavours.id}`); await page.waitForSelector(".tg-node"); await page.waitForTimeout(700);
assert.equal(await page.locator(".canvas[data-drawn='yes']").count(), 0);
const withoutLines = await untidy(page, moving2, { wait: false });
assert.ok(withoutLines.some((f) => /runs through 'booking'|runs through 'dig'|runs back through/.test(f)), `plain stepped lines run through the frames: ${JSON.stringify(withoutLines)}`);
await page.unroute("**/api/drawing");
assert.deepEqual(errors.splice(0).filter((e) => !/Failed to load resource|ERR_FAILED/.test(e)), []);

// (d) Sides chosen by hand that do not face each other: the sides are kept and the line goes around.
await openDiagram(movedFlavours.id);
// Selects an edge the way a person does: by a click on its line, with the whole diagram in view.
const clickEdge = async (id) => {
  await page.locator(".react-flow__controls-fitview").click(); await page.waitForTimeout(400);
  const line = (await measure(page)).lines.find((l) => l.id === id);
  const [x, y] = line.pts[Math.floor(line.pts.length / 2)];
  await page.mouse.click(x, y);
  await page.waitForSelector(`.react-flow__edge[data-id='${id}'].selected`);
};
await clickEdge(moving2.graph.edges.find((e) => e.source === "dig" && e.target === "finish").id);
await field("Leaves from").locator("select").selectOption("top");
await field("Arrives at").locator("select").selectOption("right");
await page.waitForSelector(".save-saved");
let sidesSet = await api(`/processes/${movedFlavours.id}`);
const hand = sidesSet.graph.edges.find((e) => e.source === "dig" && e.target === "finish");
assert.deepEqual([hand.source_handle, hand.target_handle], ["top", "right"], "the sides chosen by hand are stored");
assert.deepEqual(await untidy(page, sidesSet), []);
{
  const m = await measure(page);
  const [line, frame, end] = [lineOf(m, sidesSet, "dig", "finish"), nodeBox(m, "dig"), nodeBox(m, "finish")];
  assert.ok(Math.abs(line.pts[0][1] - frame[1]) < 3, "the line leaves the upper side of the frame");
  assert.ok(Math.abs(line.pts.at(-1)[0] - end[2]) < 3 && line.pts.at(-3)[0] > end[2], "and arrives at the right side of the end event, from the right");
}
await shot("57-sides-by-hand");

// (e) A flow the layout had sent around something (data.detour), given other sides and then another
// end by hand: the detour of before is gone and the new line is clear.
const review2 = await post(`/templates/${reviewTpl.id}/processes`, { name: "UI layout review" });
const around2 = review2.graph.edges.find((e) => e.data?.detour !== undefined);
assert.ok(around2, "the layout sent a line around something");
let reviewNow = await openDiagram(review2.id);
assert.deepEqual(await untidy(page, reviewNow), []);
await clickEdge(around2.id);
await field("Arrives at").locator("select").selectOption("top");
await page.waitForSelector(".save-saved");
reviewNow = await api(`/processes/${review2.id}`);
let turnedEdge = reviewNow.graph.edges.find((e) => e.id === around2.id);
assert.equal(turnedEdge.data?.detour, undefined, "the detour went with the side");
assert.equal(turnedEdge.target_handle, "top");
assert.deepEqual(await untidy(page, reviewNow), [], "the line with the new side is clear");
await shot("58-side-changed-detour-gone");
// Reconnect: drag the end of the flow from 'Ready' onto the left side of the action after it.
const next = reviewNow.graph.edges.find((e) => e.source === turnedEdge.target);
await page.locator(".react-flow__controls-fitview").click(); await page.waitForTimeout(400);
const gripAt = await page.locator(`.react-flow__edge[data-id='${around2.id}'] .react-flow__edgeupdater-target`).boundingBox();
const landAt = await page.locator(`.react-flow__node[data-id='${next.target}'] .react-flow__handle-bottom`).boundingBox();
await page.mouse.move(gripAt.x + gripAt.width / 2, gripAt.y + gripAt.height / 2); await page.mouse.down();
for (let i = 1; i <= 10; i++) await page.mouse.move(gripAt.x + gripAt.width / 2 + ((landAt.x + landAt.width / 2 - gripAt.x - gripAt.width / 2) * i) / 10, gripAt.y + gripAt.height / 2 + ((landAt.y + landAt.height / 2 - gripAt.y - gripAt.height / 2) * i) / 10);
await page.mouse.up();
await page.waitForSelector(".save-saved");
reviewNow = await api(`/processes/${review2.id}`);
turnedEdge = reviewNow.graph.edges.find((e) => e.id === around2.id);
assert.deepEqual([turnedEdge.target, turnedEdge.target_handle, turnedEdge.data?.detour], [next.target, "bottom", undefined], "the flow now ends at the other node, without a detour");
assert.deepEqual(await untidy(page, reviewNow), [], "the reconnected line is clear");
await shot("59-reconnected");

// --- lines among lines: no two flows drawn as one, crossings only where there is no way around
for (const t of (await api("/templates")).templates) {
  assert.deepEqual(await crossings(page, await openDiagram(t.id)), [], `no flows cross in '${t.name}'`);
}
const hard = async (name, source) => openDiagram((await post("/processes", { source: `name: ${name}\n${source}` })).id);
// Three rework loops under one path, two of them out of the same action: each on a level of its own.
let tangled = await hard("UI loops", `
nodes:
  - { id: a, kind: "bpmn:task", name: A }
  - { id: b, kind: "bpmn:task", name: B }
  - { id: c, kind: "bpmn:task", name: C }
  - { id: d, kind: "bpmn:task", name: D }
  - { id: e, kind: "bpmn:task", name: E }
edges:
  - { from: a, to: b }
  - { from: b, to: c }
  - { from: c, to: d }
  - { from: d, to: e }
  - { from: c, to: a, name: again }
  - { from: d, to: b, name: redo }
  - { from: e, to: a, name: from scratch }
  - { from: d, to: a }
`);
assert.deepEqual([await untidy(page, tangled), await crossings(page, tangled)], [[], []]);
await shot("67-loops-apart");
// Sides set by hand so that two flows have to cross: they cross once, and none runs along another.
tangled = await hard("UI swap", `
nodes:
  - { id: a, kind: "bpmn:task", name: A, position: { x: 100, y: 100 } }
  - { id: b, kind: "bpmn:task", name: B, position: { x: 100, y: 300 } }
  - { id: c, kind: "bpmn:task", name: C, position: { x: 500, y: 100 } }
  - { id: d, kind: "bpmn:task", name: D, position: { x: 500, y: 300 } }
edges:
  - { from: a, to: d, source_handle: right, target_handle: left }
  - { from: b, to: c, source_handle: right, target_handle: left }
  - { from: a, to: c, source_handle: right, target_handle: left }
  - { from: b, to: d, source_handle: right, target_handle: left }
`);
assert.deepEqual(await untidy(page, tangled), []);
assert.equal((await crossings(page, tangled)).length, 1, "one crossing is all there is");
// There the flow that runs level hops over the other in a small arch, so that the two are not taken to meet.
const arches = await page.evaluate(() =>
  [...document.querySelectorAll(".react-flow__edge-path")].filter((p) => /A5 5 0 0 [01] /.test(p.getAttribute("d") ?? "")).length,
);
assert.equal(arches, 1, "one flow hops over the other where they cross");
await shot("68-one-crossing");
// An action in the middle of a fan that also sends to the end: its flow leaves the fan at one place.
tangled = await hard("UI fan", `
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: split, kind: "bpmn:parallelGateway" }
  - { id: a, kind: "bpmn:task", name: A }
  - { id: b, kind: "bpmn:task", name: B }
  - { id: c, kind: "bpmn:task", name: C }
  - { id: d, kind: "bpmn:task", name: D }
  - { id: join, kind: "bpmn:parallelGateway" }
  - { id: after, kind: "bpmn:task", name: After }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: split }
  - { from: split, to: a }
  - { from: split, to: b }
  - { from: split, to: c }
  - { from: split, to: d }
  - { from: a, to: join }
  - { from: b, to: join }
  - { from: c, to: join }
  - { from: d, to: join }
  - { from: join, to: after }
  - { from: after, to: end }
  - { from: after, to: a, name: once more }
  - { from: b, to: end, name: enough }
`);
assert.deepEqual(await untidy(page, tangled), []);
const fanCrossings = await crossings(page, tangled);
assert.ok(fanCrossings.length <= 2 && fanCrossings.every((c) => c.includes("b -> end")), `only the flow that leaves the fan crosses: ${fanCrossings}`);
await shot("69-fan");

// --- a data object in the way, a node close over the line, a title over a start event: the line keeps clear
tangled = await hard("UI border", `
nodes:
  - { id: a, kind: "bpmn:task", name: A, position: { x: 100, y: 100 } }
  - { id: over, kind: "bpmn:task", name: Over, position: { x: 300, y: 58 } }
  - { id: memo, kind: "bpmn:dataObject", name: Memo, position: { x: 480, y: 110 } }
  - { id: b, kind: "bpmn:task", name: B, position: { x: 600, y: 100 } }
edges:
  - { from: a, to: b, source_handle: right, target_handle: left }
`);
assert.deepEqual(await untidy(page, tangled), []);
await shot("70-around-a-data-object");
tangled = await hard("UI title", `
nodes:
  - { id: sub, kind: "bpmn:subProcess", name: A long title for this frame, position: { x: 100, y: 100 }, size: { width: 520, height: 240 } }
  - { id: s, kind: "bpmn:startEvent", parent: sub, position: { x: 130, y: 130 } }
  - { id: w, kind: "bpmn:task", name: Work, parent: sub, position: { x: 420, y: 220 } }
  - { id: v, kind: "bpmn:task", name: Verify, parent: sub, position: { x: 150, y: 240 } }
edges:
  - { from: s, to: w, source_handle: top, target_handle: top, name: go }
  - { from: v, to: w, source_handle: top, target_handle: top }
`);
assert.deepEqual(await untidy(page, tangled), []);
await shot("71-under-the-title");
// A side with another node 6px in front of it: the line leaves by that side, through the gap, and around.
tangled = await hard("UI walled", `
nodes:
  - { id: a, kind: "bpmn:task", name: A, position: { x: 100, y: 100 } }
  - { id: wall, kind: "bpmn:task", name: Wall, position: { x: 236, y: 60 }, size: { width: 130, height: 150 } }
  - { id: b, kind: "bpmn:task", name: B, position: { x: 500, y: 100 } }
  - { id: near, kind: "bpmn:task", name: Near, position: { x: 100, y: 400 } }
  - { id: next, kind: "bpmn:task", name: Next, position: { x: 252, y: 400 } }
edges:
  - { from: a, to: b, source_handle: right, target_handle: left }
  - { from: near, to: next, source_handle: bottom, target_handle: top }
`);
assert.deepEqual(await untidy(page, tangled), [], "no line runs through a node");
await shot("72-through-the-gap");

// --- the item pages draw the same lines, with what is pinned on the nodes: where the item is, how often it came by
for (const id of [i1, i2, autoItem, stuckItem, structItem, flItem, risky, letter, bigOne, unclear, handItem, booking, dug]) {
  const it = await api(`/items/${id}`);
  await page.goto(`${base}/items/${id}`); await page.waitForSelector(".tg-node");
  const shown = await api(`/processes/${it.process_id}`);
  assert.deepEqual(await untidy(page, shown), [], `the page of item '${it.name}' is drawn tidily`);
  assert.ok((await measure(page)).badges.length > 0, `the page of item '${it.name}' shows badges`);
}

// --- what a state decides for itself, variables of its own, what is carried: set in the editor
const ownWays = await post("/processes", {
  source: `
name: UI own conditions
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: polish, kind: "bpmn:task", name: Polish }
  - { id: draft, kind: "bpmn:subProcess", name: Draft }
  - { id: memo, kind: "bpmn:dataObject", name: Memo, parent: draft }
  - { id: write, kind: "bpmn:task", name: Write, parent: draft }
  - { id: tell, kind: "bpmn:intermediateEvent", name: Tell, auto_complete: true, data: { event_type: signal, signal: ui-told, throws: true } }
  - { id: enough, kind: "bpmn:intermediateEvent", name: Enough, data: { event_type: conditional, condition: "stock >= 10" } }
  - { id: hand, kind: "bpmn:callActivity", name: Hand on, data: { called_process: UI scripted gate } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: polish }
  - { from: polish, to: draft }
  - { from: draft, to: tell }
  - { from: tell, to: enough }
  - { from: enough, to: hand }
  - { from: hand, to: end }
`,
});
assert.deepEqual(ownWays.warnings, []);
await page.goto(`${base}/processes/${ownWays.id}`); await page.waitForSelector(".tg-node");
const saved = async () => { await page.waitForSelector(".save-saved"); return nodesOf(ownWays.id); };
// A completion condition and a loop condition, each in a scripting language.
await node("Polish").click();
await field("Repeats").locator("select").selectOption("multi");
await field("List").locator("input").fill("rows");
await field("Stop when").locator("input").fill("instances['completed'] >= 2");
await field("Stop condition language").locator("select").selectOption("python");
assert.match(await field("Stop condition language").innerText(), /A worker works it out with python3/);
assert.deepEqual((await saved()).polish.data.multi_instance, { collection: "rows", completion_condition: "instances['completed'] >= 2", completion_language: "python" });
await field("Repeats").locator("select").selectOption("loop");
await field("Run again while").locator("input").fill("nope.x > 1");
await field("Loop condition language").locator("select").selectOption("javascript");
assert.deepEqual((await saved()).polish.data, { loop: { condition: "nope.x > 1", language: "javascript" } });
// A sub-process that keeps its variables, and a data object that declares one.
await page.locator(".tg-node.is-frame", { hasText: "Draft" }).click({ position: { x: 60, y: 12 } });
await page.locator(".check-field", { hasText: "Keeps what is set inside to itself" }).locator("input").check();
assert.deepEqual((await saved()).draft.data, { own_variables: true });
await node("Memo").click();
await field("Variable of the sub-process").locator("input").fill("memo");
assert.deepEqual((await saved()).memo.data, { variable: "memo" });
// What a thrown signal carries.
await node("Tell").click();
await field("Carries").locator("select").selectOption("some");
await field("Carried variables").locator("textarea").fill("loud = volume > 5");
assert.deepEqual((await saved()).tell.data.payload, { loud: "volume > 5" });
await field("Carries").locator("select").selectOption("all");
assert.equal((await saved()).tell.data.payload, "all");
// The language of a conditional event.
await node("Enough").click();
await field("Condition language").locator("select").selectOption("groovy");
assert.match(await field("Condition language").innerText(), /A worker works it out with groovy/);
assert.deepEqual((await saved()).enough.data, { event_type: "conditional", condition: "stock >= 10", language: "groovy" });
// What a call activity hands over and takes back.
await node("Hand on").click();
await field("Hands over").locator("select").selectOption("all");
assert.equal((await saved()).hand.data.input_all, true);
await field("Hands over").locator("select").selectOption("inputs");
assert.equal((await saved()).hand.data.input_all, false);
await page.locator(".check-field", { hasText: "Takes back every variable" }).locator("input").check();
assert.equal((await saved()).hand.data.output_all, true);
await shot("63-own-conditions-fields");
assert.deepEqual((await api(`/processes/${ownWays.id}`)).warnings, [], "the process is still valid");
// The start of a process on a condition: no scripting language there, and the engine can look by itself.
const byClock = await post("/processes", {
  source: `
name: UI by the clock
nodes:
  - { id: begin, kind: "bpmn:startEvent", name: Some day, data: { event_type: conditional, condition: '=today() > date("2999-01-01")' } }
  - { id: work, kind: "bpmn:task", name: Work }
edges:
  - { from: begin, to: work }
`,
});
await page.goto(`${base}/processes/${byClock.id}`); await page.waitForSelector(".tg-node");
await node("Some day").click();
assert.deepEqual(await field("Condition language").locator("option").evaluateAll((l) => l.map((o) => o.value)), ["", "feel"]);
await field("Look every").locator("input").fill("1h");
await page.waitForSelector(".save-saved");
assert.equal((await nodesOf(byClock.id)).begin.data.check_every, "1h");
assert.match(await field("Look every").innerText(), /The engine looks at the condition by itself/);
await shot("64-conditional-start-by-the-clock");

// --- a loop condition the worker cannot evaluate: the item's page says so, and offers both ways out
const stuckLoop = (await post("/items", { process_id: ownWays.id, name: "ui-own-1" })).id;
await post(`/items/${stuckLoop}/states/close`, { node_id: "polish", actor: "pl-gui" });
await page.goto(`${base}/items/${stuckLoop}`);
const asksCard = card("Polish");
await asksCard.getByText(/A worker could not evaluate its loop condition/).waitFor({ timeout: 20000 });
assert.equal(await asksCard.getByRole("button", { name: /Retry/ }).count(), 1);
await shot("65-loop-condition-unanswered");
// Retry: it fails again, and is shown again. Then by hand: the loop ends and the item goes on.
await asksCard.getByRole("button", { name: /Retry/ }).click();
await page.waitForFunction(async (id) => {
  const jobs = (await (await fetch(`/api/jobs?item_id=${id}`)).json()).jobs;
  return jobs.filter((j) => j.spec?.asks === "loop").some((j) => j.status === "failed" && j.attempt >= 2);
}, stuckLoop, { timeout: 20000 });
await page.reload(); await asksCard.getByText(/A worker could not evaluate its loop condition/).waitFor({ timeout: 20000 });
await asksCard.getByRole("button", { name: /^Close/ }).click();
await page.waitForSelector(".tg-node.is-active:has-text('Write')");
item = await api(`/items/${stuckLoop}`);
assert.deepEqual([item.tracking.current.map((v) => v.node_name), item.tracking.problems], [["Write"], []]);

// --- a start that needs two messages: the Send dialog says what was remembered
const bothUi = await post("/processes", {
  source: `
name: UI both
nodes:
  - id: begin
    kind: "bpmn:startEvent"
    name: Both
    data: { parallel: true, events: [ { event_type: message, message: ui-order }, { event_type: message, message: ui-payment } ] }
  - { id: ship, kind: "bpmn:task", name: Ship }
edges:
  - { from: begin, to: ship }
`,
});
assert.deepEqual(bothUi.warnings, []);
await page.goto(`${base}/processes/${bothUi.id}`); await page.waitForSelector(".tg-node");
await node("Both").click();
assert.match(await page.locator(".check-field", { hasText: "Needs all of them" }).innerText(), /the item is created when all have come/);
await page.goto(base + "/"); await page.waitForSelector(".table");
await page.getByRole("button", { name: /Send message or signal/ }).click();
const twoPart = page.getByRole("dialog");
await twoPart.getByLabel("Name").fill("ui-order");
await twoPart.getByLabel("Key").fill("K1");
await twoPart.getByRole("button", { name: "Send" }).click();
await twoPart.locator(".delivery.ok").waitFor();
assert.match(await twoPart.locator(".delivery").innerText(), /Remembered by\s+UI both\s+at\s+Both\s+for\s+K1: 1 of 2 events have come/);
await shot("66-start-remembered");
await twoPart.getByLabel("Name").fill("ui-payment");
await twoPart.getByRole("button", { name: "Send" }).click();
await twoPart.getByText(/Started/).waitFor();
assert.match(await twoPart.locator(".delivery").innerText(), /Started[\s\S]*in\s+UI both/);
assert.equal((await api(`/items?process_id=${bothUi.id}`)).items.length, 1);
await page.keyboard.press("Escape");

// --- VSM + BPMN template, dark scheme
const tpl = (await api("/templates")).templates.find((t) => t.name.startsWith("Delivery"));
await page.emulateMedia({ colorScheme: "dark" });
await page.goto(`${base}/processes/${tpl.id}`); await page.waitForSelector(".tg-node.kind-vsm-process");
assert.ok(await page.locator(".tg-node.kind-bpmn-exclusiveGateway").count(), "BPMN gate inside the VSM");
await shot("10-vsm-dark");
await page.goto(`${base}/items/${i2}`); await page.waitForSelector(".tg-node"); await shot("11-item-dark");
await page.goto(`${base}/items/${autoItem}`); await page.waitForSelector(".tg-node"); await shot("20-exec-item-dark");
await page.goto(`${base}/processes/${struct.id}`); await page.waitForSelector(".tg-node.is-frame"); await shot("27-structure-editor-dark");
await page.goto(`${base}/items/${structItem}`); await page.waitForSelector(".tg-node.is-frame"); await shot("28-structure-item-dark");

// The newer shapes in the dark scheme: sub-process flavours, the complex gate, events with several
// definitions, the event-based gate that creates items. Their lines must stand out from the canvas.
const contrast = (selector) =>
  page.evaluate((sel) => {
    const lum = (color) => {
      const [r, g, b] = color.match(/[\d.]+/g).slice(0, 3).map((v) => Number(v) / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const el = document.querySelector(sel);
    if (!el) return null;
    let back = el.closest(".react-flow");
    while (back && /rgba?\(0, 0, 0, 0\)|transparent/.test(getComputedStyle(back).backgroundColor)) back = back.parentElement;
    const [a, b] = [lum(getComputedStyle(el).stroke), lum(getComputedStyle(back ?? document.body).backgroundColor)];
    return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
  }, selector);
const readable = async (selectors) => {
  for (const selector of selectors) {
    const ratio = await contrast(selector);
    assert.ok(ratio !== null && ratio >= 3, `'${selector}' stands out from the dark canvas (contrast ${ratio === null ? "not found" : ratio.toFixed(1)})`);
  }
};
await page.goto(`${base}/processes/${flavours.id}`); await page.waitForSelector(".tg-node.is-frame");
await readable(["rect.frame-inner", "rect.shape.dotted", ".mark-tilde", ".glyph-cross", ".tg-node.kind-bpmn-complexGateway path.marker", ".tg-node.kind-bpmn-startEvent circle.dashed"]);
await shot("48-flavours-dark");
await page.goto(`${base}/processes/${several.id}`); await page.waitForSelector(".tg-node");
await readable([".glyph-multiple", ".glyph-multiple.filled"]);
await shot("49-several-events-dark");
await page.goto(`${base}/processes/${waysIn.id}`); await page.waitForSelector(".tg-node");
await readable([".gate-all"]);
await shot("50-ways-in-dark");
await page.goto(`${base}/items/${handItem}`); await page.waitForSelector(".tg-node"); await shot("51-event-sub-item-dark");

// The two names that used to sit on a line, in the dark scheme.
await checkFinished("60-finished-name-dark");
await checkNudge("61-nudge-name-dark");
assert.deepEqual(await untidy(page, await openDiagram(movedFlavours.id)), []);
await shot("62-led-around-dark");

assert.deepEqual(errors, [], "the pages log no errors");
console.log(`ui: ok (screenshots in ${out})`);
await browser.close();
