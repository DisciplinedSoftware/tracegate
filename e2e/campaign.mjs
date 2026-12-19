// Campaign reports in the browser (plan, slice I), against a real publication service:
// - a campaign with a command retried by the worker, an alternative not taken and called child runs
//   is reported on the desktop with what each figure is made of;
// - the published revision shows the same figures in the viewer, and a figure opens to the runs it
//   counts, which open in the viewer.
//   node --import ./auth.mjs campaign.mjs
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
  for (let i = 0; i < 200; i++) {
    const v = await f();
    if (v) return v;
    await sleep(150);
  }
  assert.fail(`waited too long for ${what}`);
};

const tag = Date.now().toString(36);
const project = await json("POST", "/projects", { name: `Campaigns ${tag}` });
const spring = await json("POST", `/projects/${project.id}/campaigns`, { name: "Spring" });
const contract = { version: 1, outcomes: { pass: { exit_codes: [0] } } };
// A pinned item's result names the definitions it was made for.
const passes = `printf '{"tracegate_result":1,"operation_id":"%s","definition_digest":"%s","outcome":"pass","data":{}}' "$TG_OPERATION_ID" "$TG_DEFINITION_DIGEST" > "$TG_OUTPUT"`;
const marker = `${dir}/campaign-flaky-${tag}`;
await json("POST", "/processes", {
  project_id: project.id,
  source: JSON.stringify({
    name: "Unit",
    nodes: [
      { id: "u_start", kind: "bpmn:startEvent" },
      { id: "test", kind: "bpmn:task", name: "Test the unit", data: { task_type: "user" } },
      { id: "u_end", kind: "bpmn:endEvent" },
    ],
    edges: [
      { from: "u_start", to: "test" },
      { from: "test", to: "u_end" },
    ],
  }),
});
const ship = await json("POST", "/processes", {
  project_id: project.id,
  source: JSON.stringify({
    name: "Ship",
    nodes: [
      { id: "start", kind: "bpmn:startEvent" },
      { id: "fork", kind: "bpmn:parallelGateway" },
      // Fails the first time it runs in a workspace, passes on its retry.
      {
        id: "flaky",
        kind: "bpmn:task",
        name: "Flaky check",
        run: { command: `if [ -f '${marker}' ]; then ${passes}; else touch '${marker}'; exit 1; fi`, retries: 1, result: contract },
        data: { mandatory: { accept: ["pass"] } },
      },
      { id: "steady", kind: "bpmn:task", name: "Steady check", run: { command: passes, result: contract }, data: { mandatory: { accept: ["pass"] } } },
      { id: "join", kind: "bpmn:parallelGateway" },
      { id: "route", kind: "bpmn:exclusiveGateway" },
      { id: "audit", kind: "bpmn:task", name: "Audit", run: { command: passes, result: contract }, data: { mandatory: { accept: ["pass"] } } },
      { id: "units", kind: "bpmn:callActivity", name: "Check each unit", data: { called_process: "Unit", multi_instance: { collection: "units", element: "unit" } } },
      { id: "end", kind: "bpmn:endEvent" },
    ],
    edges: [
      { from: "start", to: "fork" },
      { from: "fork", to: "flaky" },
      { from: "fork", to: "steady" },
      { from: "flaky", to: "join" },
      { from: "steady", to: "join" },
      { from: "join", to: "route" },
      { id: "to_audit", from: "route", to: "audit", condition: "route = 'full'" },
      { id: "to_units", from: "route", to: "units" },
      { from: "audit", to: "end" },
      { from: "units", to: "end" },
    ],
  }),
});
const run = await json("POST", "/items", {
  process_id: ship.id,
  name: "ship 1",
  campaign_id: spring.id,
  variables: { route: "quick", units: ["io", "mesh"] },
});
// The worker runs both checks (one of them twice); then the two called runs wait for a person.
const children = await until("the called runs", async () => {
  const top = await json("GET", `/items/${run.id}/trace`);
  const units = top.visits.find((v) => v.node_id === "units");
  if (!units) return null;
  const inside = await json("GET", `/items/${run.id}/trace?scope_id=${units.id}`);
  const ids = inside.visits.map((v) => v.child_item).filter(Boolean);
  return ids.length === 2 && ids;
});
for (const child of children) await json("POST", `/items/${child}/states/close`, { node_id: "test" });
await until("the run to finish", async () => (await json("GET", `/items/${run.id}`)).status === "completed");

const report = await json("GET", `/reports/campaign?campaign_id=${spring.id}`);
assert.equal(report.totals.counts["runs.total"], 3, JSON.stringify(report.totals.counts));
assert.equal(report.totals.counts["runs.child"], 2);
assert.equal(report.totals.counts["iterations.retries"], 1, "the worker retried the flaky check once");
assert.equal(report.totals.counts["obligations.accepted"], 2);
assert.equal(report.totals.counts["obligations.excluded"], 1, "the audit not taken is not applicable");
assert.deepEqual(report.totals.coverage.denominator, { kind: "known", value: 2, why: "" });

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
await signIn(context);
const page = await context.newPage();
await page.goto(`${base}/campaigns`);
await page.getByRole("link", { name: "Campaigns" }).waitFor();
await page.getByLabel("Report on").selectOption({ label: "Spring" });
await page.getByLabel("Coverage").filter({ hasText: "2 of 2 (100%)" }).waitFor();
const ship1 = page.getByRole("region", { name: /^Ship v1 \(pinned\)/ });
await ship1.getByLabel("Retries: 1").click();
const retried = ship1.getByRole("list", { name: "What makes Retries" });
await retried.getByText("Flaky check").waitFor();
// A figure opens to the state that makes it: the run's page, at that state.
await retried.getByRole("link", { name: "ship 1" }).click();
await page.waitForURL((u) => u.pathname === `/items/${run.id}` && u.searchParams.has("visit"));
await page.getByRole("table", { name: "States" }).locator('[aria-selected="true"]').waitFor();
// The diagram of the run says what the viewer says: the flow not taken is dashed, the mandatory
// checks say where they stand (the same rule, stepMarks, on both sides).
const flowNotTaken = page.locator('.react-flow__edge[data-id="to_audit"] path.tg-edge');
// A straight horizontal line has no height: Playwright calls it hidden, so wait for it to be there.
await flowNotTaken.waitFor({ state: "attached" });
assert.match(await flowNotTaken.getAttribute("class"), /not-taken/, "the flow to the audit was not taken");
assert.doesNotMatch(await page.locator('.react-flow__edge[data-id="to_units"] path.tg-edge').getAttribute("class"), /not-taken/);
assert.equal(await page.locator('.react-flow__edge[data-id="to_audit"] title').textContent(), "Not taken");
const says = (id) => page.locator(`.react-flow__node[data-id="${id}"] .tg-node`).getAttribute("aria-description");
await page.waitForFunction(() => !!document.querySelector('.react-flow__node[data-id="flaky"] .tg-node[aria-description]'));
const desktopMarks = { flaky: await says("flaky"), steady: await says("steady"), audit: await says("audit") };
assert.equal(desktopMarks.flaky, "⚑ mandatory: accepted");
assert.equal(await page.locator('.react-flow__node[data-id="flaky"] .badge.mark-mandatory').getAttribute("title"), "⚑ mandatory: accepted");
await page.goto(`${base}/campaigns?campaign=${spring.id}`);
await page.getByLabel("Coverage").filter({ hasText: "2 of 2 (100%)" }).waitFor();
assert.equal(await ship1.getByLabel("Not applicable (alternative not taken): 1").count(), 1);
await page.getByRole("region", { name: /^Unit / }).getByLabel("Called by another run: 2").waitFor();
await page.screenshot({ path: `${shots}/campaign-desktop.png`, fullPage: true });
// Everything but the moment it was counted at: the run is finished, so nothing depends on it.
const figures = async (p) =>
  p.locator(".campaign-report").evaluate((el) => {
    const copy = el.cloneNode(true);
    copy.querySelector('[role="note"]')?.remove();
    return copy.innerText;
  });
const desktop = await figures(page);

await json("PUT", `/projects/${project.id}/sharing`, { service_url: service });
await json("POST", `/projects/${project.id}/sharing/publish`, {});
await until("the revision", async () => (await json("GET", `/projects/${project.id}/sharing`)).last_published?.revision >= 1);
const link = await json("POST", `/projects/${project.id}/sharing/links`, { label: "reader" });
const outsider = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
const viewer = await outsider.newPage();
await viewer.goto(link.address);
await viewer.getByRole("button", { name: "Campaign: Spring" }).click();
await viewer.getByLabel("Coverage").filter({ hasText: "2 of 2 (100%)" }).waitFor();
await viewer.waitForFunction((want) => location.search.includes(want), `campaign=${spring.id}`);
assert.equal(await figures(viewer), desktop, "the viewer shows the desktop's figures");
await viewer.screenshot({ path: `${shots}/campaign-viewer.png`, fullPage: true });
// A figure opens to the runs it counts, and a run opens in the viewer.
const published = viewer.getByRole("region", { name: /^Ship v1 \(pinned\)/ });
await published.getByLabel("Accepted: 2").last().click();
await published.getByRole("list", { name: "What makes Accepted" }).getByRole("button", { name: "ship 1" }).first().click();
await viewer.waitForFunction((want) => location.search.includes(want), `item=${run.id}`);
await viewer.getByRole("table", { name: "History" }).waitFor();
// The same marks on the same steps as on the desktop.
for (const [id, text] of Object.entries(desktopMarks)) {
  const name = { flaky: "Flaky check", steady: "Steady check", audit: "Audit" }[id];
  assert.equal(await viewer.locator(`g[aria-label^="${name}"]`).getAttribute("aria-description"), text, `${name} says the same in the viewer`);
}
assert.ok((await viewer.locator("polyline title").filter({ hasText: "Not taken" }).count()) >= 1);
// The whole project's runs are there too.
await viewer.getByRole("button", { name: "All runs" }).click();
await viewer.getByLabel("Coverage").filter({ hasText: "2 of 2 (100%)" }).waitFor();
await browser.close();
console.log("campaign: desktop and published figures match, contributors open, runs reachable from the report");
