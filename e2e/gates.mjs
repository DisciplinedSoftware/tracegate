// A strict process through the running desktop: a mandatory check passes, its baseline is replaced,
// its result goes stale and holds the step that requires it; the item page shows it, and "Run
// again" (with a reason) is the explicit way back. The earlier receipt stays.
//   node --import ./auth.mjs gates.mjs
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

// An external check of its own type: answered here, over REST, as an outside service would.
const type = `gates_${Date.now().toString(36)}`;
const contract = "{ version: 1, outcomes: { pass: {}, fail: {} } }";
const process_ = await json("POST", "/processes", {
  source: `name: Strict ${type}
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    name: Check
    data: { external: { type: ${type}, result: ${contract} }, mandatory: { accept: [pass], inputs: [baseline] } }
  - { id: ship, kind: "bpmn:task", name: Ship, trigger: manual, data: { requires: [check] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: ship }
  - { from: ship, to: end }
`,
});
const item = await json("POST", "/items", { process_id: process_.id, name: "strict one", variables: { baseline: "b1" } });

const pass = async () => {
  const { request } = await json("POST", "/external-requests/claim", { owner: "e2e", types: [type] });
  assert.ok(request, "a request of the check is open");
  const answer = await json("POST", `/external-requests/${request.id}/submit`, {
    token: request.token,
    operation_id: request.operation_id,
    result: { tracegate_result: 1, operation_id: request.operation_id, definition_digest: request.definition_digest,
              outcome: "pass", data: {} },
  });
  assert.equal(answer.accepted, true, JSON.stringify(answer));
};

// The check passes; the step that requires it waits for a person. Then the baseline is replaced.
await pass();
let view = await json("GET", `/items/${item.id}`);
assert.equal(view.gates.gates.find((g) => g.node_id === "check").state, "accepted");
await json("PATCH", `/items/${item.id}`, { variables: { baseline: "b2" } });
view = await json("GET", `/items/${item.id}`);
assert.equal(view.gates.gates.find((g) => g.node_id === "check").state, "stale");

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 1000 } });
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
await page.goto(`${base}/items/${item.id}`);
const panel = page.getByRole("region", { name: "Mandatory checks" });
await panel.waitFor();
assert.match(await panel.innerText(), /stale/);
assert.match(await panel.innerText(), /baseline/);
await panel.getByRole("button", { name: "Run again" }).click();
await panel.getByLabel(/Why run 'Check' again/).fill("baseline b2");
await panel.getByRole("button", { name: "Run again" }).click();
await panel.getByText("running").waitFor();
await pass();
await page.reload();
await panel.waitFor();
await panel.getByText("accepted").waitFor();
await panel.getByRole("button", { name: /Show 2 receipts/ }).click();
assert.match(await panel.innerText(), /stale/, "the old receipt stays");
await panel.screenshot({ path: `${shots}/mandatory-checks.png` });
assert.deepEqual(errors, []);
await browser.close();

view = await json("GET", `/items/${item.id}`);
assert.deepEqual(view.gates.receipts.map((r) => r.status), ["stale", "current"]);
console.log("gates: ok");
