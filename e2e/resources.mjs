// Resource locks through the running desktop: two external requests that write the same target,
// one taken and the other held back with its reason and place in the queue; the Resources panel
// on the Status page shows both and sets a capacity limit.
//   node --import ./auth.mjs resources.mjs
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

const type = `locks_${Date.now().toString(36)}`;
const target = `/srv/${type}`;
const process_ = await json("POST", "/processes", {
  source: `name: Writes ${type}
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: write
    kind: "bpmn:task"
    name: Write the target
    data: { external: { type: ${type}, resources: [{ key: "path:\${target}", mode: write }], result: { version: 1, outcomes: { done: {} } } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: write }
  - { from: write, to: end }
`,
});
await json("POST", "/items", { process_id: process_.id, name: "first writer", variables: { target } });
await json("POST", "/items", { process_id: process_.id, name: "second writer", variables: { target: `${target}/./` } });

const { request: first } = await json("POST", "/external-requests/claim", { owner: "e2e", types: [type] });
assert.ok(first, "the first writer is taken");
// Another responder (the same one would be handed back what it took and did not acknowledge).
const { request: none } = await json("POST", "/external-requests/claim", { owner: "e2e-other", types: [type] });
assert.equal(none, null, "the second writer is held back: same target");
const status = await json("GET", "/resources");
const waiting = status.waiting.find((w) => w.item_name === "second writer");
assert.ok(waiting, JSON.stringify(status));
assert.match(waiting.waits_for[0], new RegExp(`path:${target} is held \\(write\\)`));

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 1000 } });
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
await page.goto(`${base}/`);
const panel = page.getByRole("region", { name: "Resources" });
await panel.waitFor();
await panel.getByText(`path:${target}`).first().waitFor();
assert.match(await panel.innerText(), /#1 Write the target of second writer \(external\): path:.* is held \(write\) by 'Write the target' of 'first writer'/);
await panel.getByLabel("Capacity pool").fill(`farm_${type}`);
await panel.getByLabel("Slots").fill("3");
await panel.getByRole("button", { name: "Set limit" }).click();
await panel.getByText(`farm_${type}: 0 of 3 in use`).waitFor();
await panel.screenshot({ path: `${shots}/resources-panel.png` });
assert.deepEqual(errors, []);
await browser.close();

// The first writer answers; the second can be taken now.
await json("POST", `/external-requests/${first.id}/submit`, {
  token: first.token,
  operation_id: first.operation_id,
  result: { tracegate_result: 1, operation_id: first.operation_id, outcome: "done", data: {} },
});
const { request: second } = await json("POST", "/external-requests/claim", { owner: "e2e-other", types: [type] });
assert.ok(second, "the second writer is taken once the first let go");
await json("POST", `/external-requests/${second.id}/submit`, {
  token: second.token,
  operation_id: second.operation_id,
  result: { tracegate_result: 1, operation_id: second.operation_id, outcome: "done", data: {} },
});
console.log("resources: ok");
