// A report as it stood at an earlier moment, on the desktop: the campaign report and a process's
// report, chosen with the "As of" picker, show the runs of then, not of now; "Now" goes back.
//   node --import ./auth.mjs asof.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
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

const tag = Date.now().toString(36);
const project = await json("POST", "/projects", { name: `As of ${tag}` });
const signOff = await json("POST", "/processes", {
  project_id: project.id,
  source: JSON.stringify({
    name: `Sign-off ${tag}`,
    nodes: [
      { id: "start", kind: "bpmn:startEvent" },
      { id: "sign", kind: "bpmn:task", name: "Sign" },
      { id: "end", kind: "bpmn:endEvent" },
    ],
    edges: [
      { from: "start", to: "sign" },
      { from: "sign", to: "end" },
    ],
  }),
});
const first = await json("POST", "/items", { process_id: signOff.id, name: `first ${tag}` });
// The moment: one run, waiting for its sign-off. (Whole seconds: what the picker takes.)
await sleep(1100);
const moment = new Date(Math.floor(Date.now() / 1000) * 1000);
await sleep(1100);
await json("POST", "/items", { process_id: signOff.id, name: `second ${tag}` });
await json("POST", `/items/${first.id}/states/close`, { node_id: "sign", actor: "e2e" });

const then = await json("GET", `/reports/campaign?project_id=${project.id}&as_of=${moment.toISOString()}`);
const now = await json("GET", `/reports/campaign?project_id=${project.id}`);
assert.equal(then.totals.counts["runs.total"], 1, JSON.stringify(then.totals.counts));
assert.equal(then.totals.counts["runs.status.in_progress"], 1);
assert.equal(now.totals.counts["runs.total"], 2);
assert.equal(now.totals.counts["runs.status.completed"], 1);
const thenProcess = await json("GET", `/reports/processes/${signOff.id}?as_of=${moment.toISOString()}`);
assert.equal(thenProcess.items.total, 1, JSON.stringify(thenProcess.items));
assert.equal(thenProcess.generated_at, moment.toISOString());

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1400, height: 1000 } });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
const pad = (n) => String(n).padStart(2, "0");
const local = (d) =>
  `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;

// The campaign report: now, then as of the moment, then now again.
await page.goto(`${base}/campaigns`);
const totals = page.getByRole("definition").filter({ hasText: / completed · / });
await totals.filter({ hasText: "1 completed · 1 in progress" }).waitFor();
await page.getByLabel("As of").fill(local(moment));
// Typed, not yet applied: still now.
await sleep(600);
assert.equal(await totals.filter({ hasText: "1 completed · 1 in progress" }).count(), 1);
await page.getByLabel("As of").press("Enter");
await totals.filter({ hasText: "0 completed · 1 in progress" }).waitFor();
await page.getByRole("note").filter({ hasText: /^As it stood at .*rebuilt from the journal/ }).waitFor();
assert.match(page.url(), /as_of=/);
await page.screenshot({ path: `${shots}/asof-campaign.png`, fullPage: true });
// A link to the report of then opens it as of then.
await page.goto(page.url());
await totals.filter({ hasText: "0 completed · 1 in progress" }).waitFor();
await page.getByRole("button", { name: "Now" }).click();
await totals.filter({ hasText: "1 completed · 1 in progress" }).waitFor();
assert.doesNotMatch(page.url(), /as_of=/);

// The process's report, as of the moment: one item, not two.
await page.goto(`${base}/processes/${signOff.id}`);
await page.getByRole("tab", { name: "Report" }).or(page.getByRole("button", { name: "Report", exact: true })).first().click();
const items = page.locator(".tile").filter({ hasText: "Items" }).locator(".tile-value");
await items.filter({ hasText: /^2$/ }).waitFor();
// Applied when the field is left.
await page.getByLabel("As of").fill(local(moment));
await page.getByLabel("As of").evaluate((el) => el.blur());
await items.filter({ hasText: /^1$/ }).waitFor();
await page.screenshot({ path: `${shots}/asof-process.png`, fullPage: true });

// A moment before the workspace was made is refused, and says why.
await page.getByLabel("As of").fill("2001-01-01T00:00:00");
await page.getByLabel("As of").press("Enter");
await page.getByText(/before this workspace was made/).waitFor();

assert.deepEqual(errors, []);
await browser.close();
console.log("asof: the campaign and process reports of an earlier moment show the runs of then; Now goes back; a moment before the workspace is refused");
