// A loop with a progress check through the running desktop: an external action answered over REST
// goes round without progress, the loop pauses, the item page says why, and "Resume after
// correction" (with a reason) lets it go on; the editor explains the check's values.
//   node --import ./auth.mjs progress.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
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

const type = `progress_${Date.now().toString(36)}`;
const process_ = await json("POST", "/processes", {
  source: `name: Loop ${type}
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: fix
    kind: "bpmn:task"
    name: Fix the next issue
    data:
      external: { type: ${type}, result: { version: 1, outcomes: { done: {} } } }
      progress: { measure: fix.data.remaining, state: [fix.data.remaining], ceiling: 50 }
  - { id: more, kind: "bpmn:exclusiveGateway", name: More? }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: fix }
  - { from: fix, to: more }
  - { id: again, from: more, to: fix, condition: "fix.data.more" }
  - { id: finished, from: more, to: end }
`,
});
const item = await json("POST", "/items", { process_id: process_.id, name: "issues", variables: {} });
const answer = async (data) => {
  const { request } = await json("POST", "/external-requests/claim", { owner: "e2e", types: [type] });
  if (!request) return false;
  await json("POST", `/external-requests/${request.id}/submit`, {
    token: request.token,
    operation_id: request.operation_id,
    result: { tracegate_result: 1, operation_id: request.operation_id, outcome: "done", data },
  });
  return true;
};
assert.ok(await answer({ remaining: 3, more: true }));
assert.ok(await answer({ remaining: 3, more: true }));
assert.equal(await answer({}), false, "an unchanged state pauses the loop");
let loops = (await json("GET", `/items/${item.id}/progress`)).loops;
assert.equal(loops[0].paused?.code, "repeated", JSON.stringify(loops));

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 1000 } });
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
await page.goto(`${base}/items/${item.id}`);
const panel = page.getByRole("region", { name: "Progress checks" });
await panel.getByText(/Paused: Its state does not change/).waitFor();
await panel.getByRole("button", { name: /Show what each run measured/ }).click();
await panel.getByText(/measure 3: unchanged|Its state does not change/).first().waitFor();
await panel.screenshot({ path: `${shots}/progress-paused.png` });
await panel.getByLabel("What was corrected?").fill("the fixer pointed at the wrong branch");
await panel.getByRole("button", { name: "Resume after correction" }).click();
await panel.getByText(/Paused:/).waitFor({ state: "detached" });
loops = (await json("GET", `/items/${item.id}/progress`)).loops;
assert.equal(loops[0].paused, null);

// The editor explains the values of the check.
await page.goto(`${base}/processes/${process_.id}`);
await page.locator(".tg-node", { hasText: "Fix the next issue" }).first().click();
const props = page.locator(".props");
await props.getByText("Check progress instead of counting runs").waitFor();
await props.getByText(/The most runs this scope may ever take/).waitFor();
assert.equal(await props.getByPlaceholder("fix.remaining", { exact: true }).inputValue(), "fix.data.remaining");
const fields = props.locator(".bpmn-fields", { hasText: "Check progress instead of counting runs" });
await fields.scrollIntoViewIfNeeded();
await fields.screenshot({ path: `${shots}/progress-editor.png` });
assert.deepEqual(errors, []);
await browser.close();

assert.ok(await answer({ remaining: 0, more: false }));
assert.equal((await json("GET", `/items/${item.id}`)).status, "completed");
console.log("progress: ok");
