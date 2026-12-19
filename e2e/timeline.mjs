// Waits are kept, and a run is drawn on one time line:
// - two runs need the same bench: the second waits for its lock, then runs; the wait is kept with
//   its start, its end and what it waited for;
// - a run that calls another: its timeline takes in the called run when asked;
// - the desktop's Timeline tab and the viewer (as when the revision was taken) draw the same.
//   node --import ./auth.mjs timeline.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const service = process.env.E2E_SHARE_URL;
assert.ok(service, "run.sh starts the publication service and sets E2E_SHARE_URL");
const dir = process.env.E2E_DIR ?? "/tmp";
const shots = `${dir}/shots`;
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
const until = async (what, f, tries = 300) => {
  for (let i = 0; i < tries; i++) {
    const v = await f();
    if (v) return v;
    await sleep(150);
  }
  assert.fail(`waited too long for ${what}`);
};

const tag = Date.now().toString(36);
const project = await json("POST", "/projects", { name: `Timeline ${tag}` });
const create = (source) => json("POST", "/processes", { project_id: project.id, source: JSON.stringify(source) });
await create({
  name: `Bench ${tag}`,
  nodes: [
    { id: "start", kind: "bpmn:startEvent" },
    { id: "bench", kind: "bpmn:task", name: "Use the bench", run: { command: "sleep 2", resources: [{ key: `name:bench-${tag}`, mode: "write" }] } },
    { id: "end", kind: "bpmn:endEvent" },
  ],
  edges: [
    { from: "start", to: "bench" },
    { from: "bench", to: "end" },
  ],
});
const parent = await create({
  name: `Board ${tag}`,
  nodes: [
    { id: "start", kind: "bpmn:startEvent" },
    { id: "call", kind: "bpmn:callActivity", name: "Book the bench", data: { called_process: `Bench ${tag}` } },
    { id: "end", kind: "bpmn:endEvent" },
  ],
  edges: [
    { from: "start", to: "call" },
    { from: "call", to: "end" },
  ],
});
// Two boards, each calling a run on the bench: whichever bench run comes second waits for the first.
const boards = [];
for (const name of ["one", "two"]) boards.push(await json("POST", "/items", { process_id: parent.id, name: `board ${name} ${tag}` }));
await until("both boards to be done", async () => {
  const items = await Promise.all(boards.map((i) => json("GET", `/items/${i.id}`)));
  return items.every((i) => i.status === "completed");
}, 600);
const timelines = await Promise.all(boards.map((b) => json("GET", `/items/${b.id}/timeline?with_children=true`)));
const waited = timelines.findIndex((t) => t.runs[1]?.waits.some((w) => w.kind === "lock"));
assert.ok(waited >= 0, `one bench run waited for the lock: ${JSON.stringify(timelines.map((t) => t.runs.map((r) => r.waits)))}`);
const two = boards[waited];
const tl = timelines[waited];
assert.equal(tl.runs.length, 2, JSON.stringify(tl));
const benchRun = tl.runs[1];
assert.equal(benchRun.depth, 1);
assert.equal(benchRun.called_by.node_name, "Book the bench");
const lockWait = benchRun.waits.find((w) => w.kind === "lock");
assert.ok(lockWait.ended_at, "and got it");
assert.match(lockWait.reason, new RegExp(`name:bench-${tag} is held \\(write\\)`));
assert.ok(Date.parse(lockWait.ended_at) - Date.parse(lockWait.started_at) >= 1000, "it waited about as long as the other ran");
assert.equal(benchRun.attempts[0].status, "completed", JSON.stringify(benchRun.attempts));
assert.ok(Date.parse(benchRun.attempts[0].started_at) >= Date.parse(lockWait.started_at));

// A run parked on a step a person has to do: its timeline is of the run so far.
const signOff = await create({
  name: `Sign-off ${tag}`,
  nodes: [
    { id: "start", kind: "bpmn:startEvent" },
    { id: "sign", kind: "bpmn:task", name: "Sign off" },
    { id: "end", kind: "bpmn:endEvent" },
  ],
  edges: [
    { from: "start", to: "sign" },
    { from: "sign", to: "end" },
  ],
});
const parked = await json("POST", "/items", { process_id: signOff.id, name: `parked ${tag}` });
const open = await json("GET", `/items/${parked.id}/timeline`);
assert.equal(open.runs[0].ended_at, null);
assert.ok(open.runs[0].steps.some((s) => s.node_id === "sign" && !s.closed_at), JSON.stringify(open.runs[0].steps));

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
// The desktop: the board's timeline, then with the bench run it called.
await page.goto(`${base}/items/${two.id}`);
await page.getByRole("tab", { name: "Timeline" }).click();
const drawn = page.getByRole("img", { name: `Timeline of ${two.name}` });
await drawn.waitFor();
assert.equal(await drawn.locator('[data-kind="wait-lock"]').count(), 0, "the board itself waited for no lock");
await page.getByLabel(/With the runs it called \(1\)/).check();
const wait = drawn.locator('[data-kind="wait-lock"]');
await wait.waitFor();
const waitLabel = await wait.getAttribute("aria-label");
assert.match(waitLabel, new RegExp(`Use the bench waited for a lock or a slot .*name:bench-${tag} is held`));
assert.ok((await drawn.locator('[data-kind="attempt-completed"]').count()) >= 1);
await page.screenshot({ path: `${shots}/timeline-desktop.png`, fullPage: true });
await page.goto(`${base}/items/${parked.id}`);
await page.getByRole("tab", { name: "Timeline" }).click();
const soFar = page.getByRole("img", { name: `Timeline of ${parked.name}` });
await soFar.waitFor();
await page.getByText(/^The run so far, from /).waitFor();
assert.equal(await soFar.locator(`[data-row="${parked.name} (so far)"]`).count(), 1);
assert.equal(await soFar.locator('[data-row="Sign off"]').count(), 1);

// Published: the viewer draws the same, as when the revision was taken.
await json("PUT", `/projects/${project.id}/sharing`, { service_url: service });
await json("POST", `/projects/${project.id}/sharing/publish`);
await until("the revision to be shown", async () => (await json("GET", `/projects/${project.id}/sharing`)).last_published);
const link = await json("POST", `/projects/${project.id}/sharing/links`, { label: "timeline" });
const outsider = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
const viewer = await outsider.newPage();
viewer.on("pageerror", (e) => errors.push(String(e)));
await viewer.goto(link.address);
await viewer.getByRole("button", { name: `${two.name} (completed)`, exact: true }).click();
const section = viewer.getByRole("region", { name: "Timeline" });
const published = section.getByRole("img", { name: `Timeline of ${two.name}` });
await published.waitFor();
await section.getByLabel(/With the runs it called \(1\)/).check();
const publishedWait = published.locator('[data-kind="wait-lock"]');
await publishedWait.waitFor();
assert.equal(await publishedWait.getAttribute("aria-label"), waitLabel, "the same wait, said the same way");
await viewer.screenshot({ path: `${shots}/timeline-viewer.png`, fullPage: true });
// The parked run, as when the revision was taken: still the run so far, its open step up to then.
await viewer.getByRole("button", { name: new RegExp(`^${parked.name} \\(`) }).click();
const parkedSection = viewer.getByRole("region", { name: "Timeline" });
await parkedSection.getByRole("img", { name: `Timeline of ${parked.name}` }).waitFor();
await parkedSection.getByText(/^The run so far, from /).waitFor();
assert.equal(await parkedSection.locator(`[data-row="${parked.name} (so far)"]`).count(), 1);

assert.deepEqual(errors, []);
await browser.close();
console.log("timeline: a lock wait kept from start to end; the run and the run it called drawn alike on the desktop and in the viewer; a parked run drawn so far, in both");
