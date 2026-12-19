// Nested processes in the browser (plan, slice H), against a real publication service:
// - the editor's outline is a tree read with the keyboard; closing a sub-process hides its steps,
//   breadcrumbs say where a step is, focus dims the rest, search finds a step inside;
// - steps are grouped into a sub-process after a preview, a grouping that would change the process
//   is refused with the reason, and undo and redo take the change back and forth, checked as
//   grouping is (an item standing in a step holds back an undo that would move it);
// - a process that calls itself is not opened without end in the outline;
// - a link to one state of an item (?visit=) opens its history at that state, on the desktop and in
//   the viewer, even far down a long list (the page that holds it is opened, earlier ones on demand);
//   the viewer draws the pinned version, marks the flow not taken, and opening one
//   repeated action loads one published record, not the whole history.
//   node --import ./auth.mjs nested.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const service = process.env.E2E_SHARE_URL;
assert.ok(service, "run.sh starts the publication service and sets E2E_SHARE_URL");
const shots = `${process.env.E2E_DIR ?? "/tmp"}/shots`;
const json = async (method, path, body) => {
  const response = await fetch(`${base}/api${path}`, {
    method,
    headers: { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  assert.ok(response.status < 300, `${method} ${path}: ${response.status} ${text}`);
  return text ? JSON.parse(text) : null;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const name = `Nested ${Date.now().toString(36)}`;
const project = await json("POST", "/projects", { name });
await json("POST", "/processes", {
  project_id: project.id,
  source: `name: Unit check
nodes:
  - { id: u_start, kind: "bpmn:startEvent" }
  - { id: test, kind: "bpmn:task", name: Test the unit, data: { task_type: user } }
  - { id: u_end, kind: "bpmn:endEvent" }
edges:
  - { from: u_start, to: test }
  - { from: test, to: u_end }
`,
});
const train = await json("POST", "/processes", {
  project_id: project.id,
  source: `name: Release train
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: prepare, kind: "bpmn:task", name: Prepare, data: { task_type: user } }
  - { id: route, kind: "bpmn:exclusiveGateway", name: Which review? }
  - { id: quick, kind: "bpmn:task", name: Quick check, data: { task_type: user } }
  - { id: review, kind: "bpmn:subProcess", name: Full review }
  - { id: r_start, kind: "bpmn:startEvent", parent: review }
  - { id: read, kind: "bpmn:task", name: Read the change, parent: review, data: { task_type: user } }
  - { id: r_end, kind: "bpmn:endEvent", parent: review }
  - { id: merge, kind: "bpmn:exclusiveGateway" }
  - { id: fork, kind: "bpmn:parallelGateway" }
  - { id: notes, kind: "bpmn:task", name: Write notes, data: { task_type: user } }
  - { id: units, kind: "bpmn:callActivity", name: Check each unit, data: { called_process: Unit check, multi_instance: { collection: units, element: unit } } }
  - { id: join, kind: "bpmn:parallelGateway" }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: prepare }
  - { from: prepare, to: route }
  - { id: to_quick, from: route, to: quick, name: quick, condition: "route = 'quick'" }
  - { id: to_review, from: route, to: review, name: full }
  - { from: r_start, to: read }
  - { from: read, to: r_end }
  - { from: quick, to: merge }
  - { from: review, to: merge }
  - { from: merge, to: fork }
  - { from: fork, to: notes }
  - { from: fork, to: units }
  - { from: notes, to: join }
  - { from: units, to: join }
  - { from: join, to: end }
`,
});
await json("POST", "/processes", {
  project_id: project.id,
  source: `name: Again
nodes:
  - { id: s, kind: "bpmn:startEvent" }
  - { id: again, kind: "bpmn:callActivity", name: Do it again, data: { called_process: Again } }
  - { id: e, kind: "bpmn:endEvent" }
edges:
  - { from: s, to: again }
  - { from: again, to: e }
`,
});

// A long list: one action run 1,000 times (the most the engine runs). A link to a run far down opens
// the page that holds it.
const many = await json("POST", "/processes", {
  project_id: project.id,
  source: `name: Many runs
nodes:
  - { id: m_start, kind: "bpmn:startEvent" }
  - { id: each, kind: "bpmn:task", name: Run each, data: { task_type: user, multi_instance: { collection: xs, element: x } } }
  - { id: m_end, kind: "bpmn:endEvent" }
edges:
  - { from: m_start, to: each }
  - { from: each, to: m_end }
`,
});
const manyItem = await json("POST", "/items", { process_id: many.id, name: "long", variables: { xs: Array.from({ length: 1000 }, (_, i) => i) } });
const eachVisit = (await json("GET", `/items/${manyItem.id}/trace`)).visits.find((v) => v.node_id === "each");
assert.equal(eachVisit.inside, 1000);
let farRun = null;
for (let after = null, seen = 0; !farRun; ) {
  const page = await json("GET", `/items/${manyItem.id}/trace?scope_id=${eachVisit.id}&limit=1000${after === null ? "" : `&after_seq=${after}`}`);
  if (seen + page.visits.length > 950) farRun = page.visits[950 - seen];
  seen += page.visits.length;
  after = page.next_after_seq;
}

// An item, pinned, through the review and into three runs of the repeated action.
const item = await json("POST", "/items", { process_id: train.id, name: "4.2", pin: true, variables: { route: "full", units: ["io", "mesh", "solver"] } });
for (const node of ["prepare", "read", "notes"]) await json("POST", `/items/${item.id}/states/close`, { node_id: node });
const top = await json("GET", `/items/${item.id}/trace`);
const units = top.visits.find((v) => v.node_id === "units");
assert.equal(units.inside, 3, JSON.stringify(top.visits));
const runs = await json("GET", `/items/${item.id}/trace?scope_id=${units.id}`);
assert.equal(runs.visits.length, 3);
const second = runs.visits[1];

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 1000 } });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
await signIn(context);
const page = await context.newPage();
await page.goto(`${base}/processes/${train.id}`);
// The outline is opened once; it stays open.
await page.getByRole("button", { name: "Outline", exact: true }).click();
const outline = page.getByRole("tree", { name: "Release train" });
await outline.waitFor();
const row = (id) => page.locator(`li[role=treeitem][data-id="${id}"]`);
const node = (id) => page.locator(`.react-flow__node[data-id="${id}"]`);
await node("read").waitFor();

// Keyboard: closing the sub-process hides its steps on the canvas; opening shows them again.
await row("review").focus();
await page.keyboard.press("ArrowLeft");
assert.equal(await row("review").getAttribute("aria-expanded"), "false");
await node("read").waitFor({ state: "hidden" });
await page.keyboard.press("ArrowRight");
assert.equal(await row("review").getAttribute("aria-expanded"), "true");
await node("read").waitFor();
await page.keyboard.press("ArrowDown");
assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("data-id")), "r_start", "down goes into the sub-process");
await page.keyboard.press("ArrowDown");
await page.keyboard.press("Enter");
const crumbs = page.getByRole("navigation", { name: "Breadcrumbs" });
await crumbs.getByRole("button", { name: "Full review" }).waitFor();
assert.equal(await crumbs.locator("[aria-current]").innerText(), "Read the change");

// Focus dims what is outside the sub-process.
await page.getByRole("button", { name: "Focus on Full review" }).click();
await page.waitForSelector(`.react-flow__node[data-id="prepare"].out-of-focus`);
assert.equal(await node("read").evaluate((n) => n.classList.contains("out-of-focus")), false);
await page.getByRole("button", { name: "Leave focus" }).click();

// Search finds the step inside and keeps its frame in view.
await page.getByLabel("Find a step").fill("read the");
await row("read").waitFor();
await row("review").waitFor();
assert.equal(await row("prepare").count(), 0);
await page.getByLabel("Find a step").fill("");

// A grouping that would change the process is refused, with the reason, and nothing is applied.
await page.getByLabel("Choose Prepare").check();
await page.getByLabel("Choose Write notes").check();
await page.getByRole("button", { name: /Group 2 into a sub-process/ }).click();
let dialog = page.getByRole("dialog");
await dialog.getByRole("alert").getByText(/Not possible without changing what the process does/).waitFor();
assert.equal(await dialog.getByRole("button", { name: "Apply" }).isDisabled(), true);
await dialog.getByRole("button", { name: "Cancel" }).click();
await page.getByRole("button", { name: "Clear choice" }).click();

// Grouped after a preview: ids kept, flows redirected, then undone and redone.
await page.getByLabel("Choose Write notes").check();
await page.getByRole("button", { name: /Group 1 into a sub-process/ }).click();
dialog = page.getByRole("dialog");
await dialog.getByLabel("Name of the sub-process").fill("Release notes");
const preview = dialog.getByRole("status", { name: "What will change" });
await preview.getByText("A new sub-process 'Release notes' holds Write notes.").waitFor();
await preview.getByText(/becomes group -> join|becomes .* -> group/).first().waitFor();
await page.screenshot({ path: `${shots}/nested-group-preview.png` });
await dialog.getByRole("button", { name: "Apply" }).click();
await row("group").waitFor();
assert.equal(await row("notes").evaluate((r) => r.parentElement?.closest("li")?.getAttribute("data-id")), "group", "the step is inside, with its id");
const grouped = await json("GET", `/processes/${train.id}`);
assert.equal(grouped.graph.nodes.find((n) => n.id === "notes").parent, "group");
await page.getByRole("button", { name: "Undo", exact: true }).click();
await row("group").waitFor({ state: "detached" });
await page.getByRole("status").filter({ hasText: /^Saved$/ }).waitFor();
for (let i = 0; i < 50 && (await json("GET", `/processes/${train.id}`)).graph.nodes.some((n) => n.id === "group"); i++) await sleep(100);
assert.ok(!(await json("GET", `/processes/${train.id}`)).graph.nodes.some((n) => n.id === "group"), "undo is saved");
await page.getByRole("button", { name: "Redo" }).click();
await row("group").waitFor();
await page.getByRole("status").filter({ hasText: /^Saved$/ }).waitFor();
assert.equal((await json("GET", `/processes/${train.id}`)).graph.nodes.find((n) => n.id === "notes").parent, "group", "redo is saved");
await page.screenshot({ path: `${shots}/nested-editor.png` });

// A called process opened from the outline (a link, no reload) starts with its own view: nothing
// focused or chosen from the caller comes with it.
await page.getByLabel("Choose Prepare").check();
await row("review").locator(":scope > .outline-line .outline-name").click();
await page.getByRole("button", { name: "Focus on Full review" }).click();
await page.waitForSelector(".react-flow__node.out-of-focus");
await row("units").locator(":scope > .outline-line .outline-twisty").click();
await outline.getByRole("link", { name: "Unit check" }).click();
await page.getByRole("tree", { name: "Unit check" }).waitFor();
await node("test").waitFor();
assert.equal(await page.locator(".react-flow__node.out-of-focus").count(), 0, "nothing is dimmed in the called process");
assert.equal(await page.getByRole("button", { name: /Group .*into a sub-process/ }).isDisabled(), true, "nothing is chosen in it");

// A process that calls itself: the outline says so instead of opening it again and again.
const again = (await json("GET", `/processes?kind=process&project_id=${project.id}`)).processes.find((p) => p.name === "Again");
await page.goto(`${base}/processes/${again.id}`);
await row("again").locator(".outline-twisty").click();
await page.getByText("Again calls itself here: not opened again").waitFor();

// A link to one run of the repeated action, on the desktop.
await page.goto(`${base}/items/${item.id}?visit=${units.id}/${second.id}`);
const states = page.getByRole("table", { name: "States" });
await states.waitFor();
await page.locator(`#visit-${second.id}[aria-selected="true"]`).waitFor();
assert.equal(await states.getByRole("button", { name: /Close Check each unit \(3 inside\)/ }).count(), 1, "its scope is open");
// The live process now has the 'Release notes' sub-process; the item, pinned, is drawn as it started.
await page.locator('.react-flow__node[data-id="notes"]').waitFor();
assert.equal(await page.locator('.react-flow__node[data-id="group"]').count(), 0, "the desktop draws the pinned version");

// The 951st run: on the desktop's fifth page of 200; that page alone is loaded, earlier ones on demand.
await page.goto(`${base}/items/${manyItem.id}?visit=${eachVisit.id}/${farRun.id}`);
await page.locator(`#visit-${farRun.id}[aria-selected="true"]`).waitFor();
const runRows = page.locator('table[aria-label="States"] tr[aria-level="2"][id^="visit-"]');
assert.equal(await runRows.count(), 200, "the page that holds the run (runs 801 to 1,000), not the 800 before it");
await page.getByRole("table", { name: "States" }).getByRole("button", { name: "Show earlier", exact: true }).click();
await page.waitForFunction(() => document.querySelectorAll('table[aria-label="States"] tr[aria-level="2"][id^="visit-"]').length === 400);
assert.equal(await page.locator(`#visit-${farRun.id}[aria-selected="true"]`).count(), 1, "still selected");

// Published, then read in the viewer.
await json("PUT", `/projects/${project.id}/sharing`, { service_url: service });
await json("POST", `/projects/${project.id}/sharing/publish`, {});
for (let i = 0; i < 150; i++) {
  const status = await json("GET", `/projects/${project.id}/sharing`);
  if (status.last_published?.revision >= 1) break;
  assert.ok(i < 149, `published: ${JSON.stringify(status)}`);
  await sleep(200);
}
const link = await json("POST", `/projects/${project.id}/sharing/links`, { label: "reader" });
const outsider = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
const viewer = await outsider.newPage();
const records = [];
viewer.on("request", (r) => r.url().includes("/records/") && records.push(r.url()));
await viewer.goto(link.address);
await viewer.getByRole("button", { name: "4.2 (in_progress)" }).click();
await viewer.getByRole("note").filter({ hasText: "as it was when the item started (the process has changed since)" }).waitFor();
await viewer.getByLabel("Write notes (passed)").waitFor();
// The pinned version: the 'Release notes' frame the live process has since is not there.
assert.equal(await viewer.locator('g[aria-label^="Release notes"]').count(), 0, "the viewer draws the pinned version");
assert.equal(await viewer.getByLabel("Write notes (passed)").count(), 1);
assert.ok((await viewer.locator("polyline title").filter({ hasText: "Not taken" }).count()) >= 1, "the flow not taken is marked");
const history = viewer.getByRole("table", { name: "History" });
await history.getByRole("button", { name: "Open Check each unit (3 inside)" }).waitFor();
const before = records.length;
await history.getByRole("button", { name: "Open Check each unit (3 inside)" }).click();
await viewer.locator(`#visit-${second.id}`).waitFor();
assert.equal(records.length - before, 1, `opening one repeated action loads one record: ${records.slice(before).join(", ")}`);
await viewer.locator(`#visit-${second.id}`).getByRole("button", { name: "Check each unit", exact: true }).click();
await viewer.waitForFunction((want) => location.search.includes(want), `visit=${units.id}/${second.id}`);
const deep = viewer.url();
await viewer.screenshot({ path: `${shots}/nested-viewer.png`, fullPage: true });

// A link to the 951st run in the viewer: the item's index names the record that holds it (the
// second of 500), and only that one of the scope's records is read.
const farLink = new URL(deep);
farLink.searchParams.set("item", manyItem.id);
farLink.searchParams.set("visit", `${eachVisit.id}/${farRun.id}`);
const farPage = await outsider.newPage();
await farPage.goto(farLink.href);
await farPage.locator(`#visit-${farRun.id}[aria-selected="true"]`).waitFor();
const farRows = farPage.locator('table[aria-label="History"] tr[aria-level="2"][id^="visit-"]');
assert.equal(await farRows.count(), 500, "the published page that holds the run (runs 501 to 1,000), not the 500 before it");
await farPage.getByRole("table", { name: "History" }).getByRole("button", { name: "Show earlier", exact: true }).waitFor();
await farPage.screenshot({ path: `${shots}/nested-viewer-far-state.png` });
await farPage.close();

// The link, opened again: the same state, its scope open.
const again2 = await outsider.newPage();
await again2.goto(deep);
await again2.locator(`#visit-${second.id}[aria-selected="true"]`).waitFor();
assert.ok(again2.url().includes(`item=${item.id}`), again2.url());
// Undo is checked as grouping is: taking the grouping back while an item (not pinned) stands in
// the grouped step would move it out of its scope under it. Refused, with the reason; nothing changes.
const guard = await json("POST", "/processes", {
  project_id: project.id,
  source: `name: Undo guard
nodes:
  - { id: g_start, kind: "bpmn:startEvent" }
  - { id: draft, kind: "bpmn:task", name: Draft it, data: { task_type: user } }
  - { id: g_end, kind: "bpmn:endEvent" }
edges:
  - { from: g_start, to: draft }
  - { from: draft, to: g_end }
`,
});
await page.goto(`${base}/processes/${guard.id}`);
await page.getByRole("tree", { name: "Undo guard" }).waitFor();
await page.getByLabel("Choose Draft it").check();
await page.getByRole("button", { name: /Group 1 into a sub-process/ }).click();
dialog = page.getByRole("dialog");
await dialog.getByLabel("Name of the sub-process").fill("Drafting");
await dialog.getByRole("button", { name: "Apply" }).click();
await row("group").waitFor();
const standing = await json("POST", "/items", { process_id: guard.id, name: "in draft" });
await page.getByRole("button", { name: "Undo", exact: true }).click();
const refusal = page.getByRole("alert", { name: "Undo refused" });
await refusal.getByText(/item 'in draft' is in 'Draft it'/).waitFor();
assert.equal((await json("GET", `/processes/${guard.id}`)).graph.nodes.find((n) => n.id === "draft").parent, "group", "nothing was taken back");
await row("group").waitFor();
assert.equal(await page.getByRole("button", { name: "Undo", exact: true }).isEnabled(), true, "the grouping can still be undone");
await page.screenshot({ path: `${shots}/nested-undo-refused.png` });
// Once the item is gone, the same undo goes through.
await json("DELETE", `/items/${standing.id}`);
await page.getByRole("button", { name: "Undo", exact: true }).click();
await row("group").waitFor({ state: "detached" });
await refusal.waitFor({ state: "detached" });
assert.equal((await json("GET", `/processes/${guard.id}`)).graph.nodes.some((n) => n.id === "group"), false, "undo is saved");

await browser.close();
console.log("nested: outline, grouping, checked undo, recursion, state links and lazy published history checked in the browser");
