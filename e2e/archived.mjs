// Archived runs in campaign reports: counted by default, in their own figure, marked where they
// are listed; "Include archived runs" off leaves them out, on the desktop and in the published
// revision.
//   node --import ./auth.mjs archived.mjs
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
const until = async (what, f) => {
  for (let i = 0; i < 300; i++) {
    const v = await f();
    if (v) return v;
    await sleep(150);
  }
  assert.fail(`waited too long for ${what}`);
};

const tag = Date.now().toString(36);
const project = await json("POST", "/projects", { name: `Archived ${tag}` });
const contract = { version: 1, outcomes: { pass: { exit_codes: [0] } } };
const passes = `printf '{"tracegate_result":1,"operation_id":"%s","definition_digest":"%s","outcome":"pass","data":{}}' "$TG_OPERATION_ID" "$TG_DEFINITION_DIGEST" > "$TG_OUTPUT"`;
const checked = await json("POST", "/processes", {
  project_id: project.id,
  source: JSON.stringify({
    name: `Checked ${tag}`,
    nodes: [
      { id: "start", kind: "bpmn:startEvent" },
      { id: "check", kind: "bpmn:task", name: "Check", run: { command: passes, result: contract }, data: { mandatory: { accept: ["pass"] } } },
      { id: "end", kind: "bpmn:endEvent" },
    ],
    edges: [
      { from: "start", to: "check" },
      { from: "check", to: "end" },
    ],
  }),
});
const kept = await json("POST", "/items", { process_id: checked.id, name: `kept ${tag}` });
const old = await json("POST", "/items", { process_id: checked.id, name: `old ${tag}` });
await until("both runs to pass", async () => {
  const items = await Promise.all([kept, old].map((i) => json("GET", `/items/${i.id}`)));
  return items.every((i) => i.status === "completed");
});
// Its receipt keeps it: deleting it archives it.
const gone = await json("DELETE", `/items/${old.id}`);
assert.equal(gone.archived, old.id, JSON.stringify(gone));

const all = await json("GET", `/reports/campaign?project_id=${project.id}`);
assert.equal(all.totals.counts["runs.total"], 2, JSON.stringify(all.totals.counts));
assert.equal(all.totals.counts["runs.archived"], 1);
assert.equal(all.totals.counts["obligations.accepted"], 2);
const marked = all.groups[0].contributors["runs.archived"][0];
assert.equal(marked.item_id, old.id);
assert.equal(marked.archived, true);
const active = await json("GET", `/reports/campaign?project_id=${project.id}&archived=false`);
assert.equal(active.totals.counts["runs.total"], 1);
assert.equal(active.totals.counts["runs.archived"] ?? 0, 0);
assert.equal(active.scope.archived, false);

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
const cards = (p) => p.getByRole("definition").filter({ hasText: / started, / });
// The desktop: counted, in its own figure, marked in the list; then left out.
await page.goto(`${base}/campaigns`);
await cards(page).filter({ hasText: "2 (2 started, 0 called, 1 archived)" }).waitFor();
await page.getByLabel("Archived: 1").click();
const list = page.getByRole("list", { name: "What makes Archived" });
await list.getByRole("listitem").filter({ hasText: `old ${tag}` }).filter({ hasText: "archived" }).waitFor();
await page.screenshot({ path: `${shots}/archived-desktop.png`, fullPage: true });
await page.getByLabel("Include archived runs").uncheck();
await cards(page).filter({ hasText: "1 (1 started, 0 called)" }).waitFor();
assert.match(page.url(), /archived=0/);
// A moment chosen keeps the filter, and the filter applies to that moment.
const pad = (n) => String(n).padStart(2, "0");
const soon = new Date(Date.now() + 60_000);
await page.getByLabel("As of").fill(`${soon.getFullYear()}-${pad(soon.getMonth() + 1)}-${pad(soon.getDate())}T${pad(soon.getHours())}:${pad(soon.getMinutes())}`);
await page.getByLabel("As of").press("Enter");
await page.waitForFunction(() => location.search.includes("as_of="));
assert.match(page.url(), /archived=0/);
assert.equal(await page.getByLabel("Include archived runs").isChecked(), false);
await cards(page).filter({ hasText: "1 (1 started, 0 called)" }).waitFor();
await page.getByRole("button", { name: "Now" }).click();
await page.waitForFunction(() => !location.search.includes("as_of="));
assert.match(page.url(), /archived=0/);
await page.getByLabel("Include archived runs").check();
await cards(page).filter({ hasText: "1 archived" }).waitFor();

// Published: both, the same way.
await json("PUT", `/projects/${project.id}/sharing`, { service_url: service });
await json("POST", `/projects/${project.id}/sharing/publish`, {});
await until("the revision", async () => (await json("GET", `/projects/${project.id}/sharing`)).last_published?.revision >= 1);
const link = await json("POST", `/projects/${project.id}/sharing/links`, { label: "reader" });
const outsider = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
const viewer = await outsider.newPage();
viewer.on("pageerror", (e) => errors.push(String(e)));
await viewer.goto(link.address);
await viewer.getByRole("button", { name: "All runs" }).click();
await cards(viewer).filter({ hasText: "2 (2 started, 0 called, 1 archived)" }).waitFor();
await viewer.getByLabel("Archived: 1").click();
await viewer.getByRole("list", { name: "What makes Archived" }).getByRole("listitem").filter({ hasText: "archived" }).waitFor();
await viewer.getByLabel("Include archived runs").uncheck();
await cards(viewer).filter({ hasText: "1 (1 started, 0 called)" }).waitFor();
await viewer.screenshot({ path: `${shots}/archived-viewer.png`, fullPage: true });

assert.deepEqual(errors, []);
await browser.close();
console.log("archived: counted by default in their own figure and marked; left out on request, on the desktop and in the viewer");
