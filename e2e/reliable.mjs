// Reliable execution against the running server, with real worker processes and a browser:
//   node reliable.mjs <path to the tracegate binary>
// Expects the server at TRACEGATE_URL to run with `--seed --workers 1`.
//   1. Result contracts: the seeded evidence example, pinned, routes on each declared outcome.
//   2. Protected work: a worker process killed with SIGKILL right after the side effect; nothing
//      runs it again, its late report is only recorded, and a person confirms it with evidence.
//   3. External actions: a request taken over MCP, acknowledged and answered over REST.
//   4. The browser shows the pinned banner, the request, and the reconciliation form.
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dir = fs.realpathSync(process.env.E2E_DIR ?? ".");
const [bin] = process.argv.slice(2);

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
const current = (i) => i.tracking.current.map((v) => v.node_id);
const fromTemplate = async (prefix, name) => {
  const { templates } = await ok("GET", "/templates");
  const t = templates.find((x) => x.name.startsWith(prefix));
  assert.ok(t, prefix);
  const p = await ok("POST", `/templates/${t.id}/processes`, { name });
  assert.deepEqual(p.warnings, [], `${prefix}: ${p.warnings}`);
  return p;
};
const children = [];
process.on("exit", () => children.forEach((c) => c.kill("SIGKILL")));

// 1. Result contracts, pinned. -------------------------------------------------------------------
const checks = await fromTemplate("Evidence check", "Evidence checks");
await ok("PATCH", `/processes/${checks.id}`, { pin_items: true });
const scenarios = { proven: "accept", partial: "review", blocked: "unblock", unproven: "review" };
const made = {};
for (const scenario of Object.keys(scenarios)) {
  made[scenario] = (await ok("POST", "/items", { process_id: checks.id, name: `check-${scenario}`, variables: { scenario } })).id;
}
for (const [scenario, lands] of Object.entries(scenarios)) {
  const i = await until(`the ${scenario} check`, async () => {
    const x = await item(made[scenario]);
    return current(x)[0] === lands && x;
  });
  assert.equal(i.variables.check.outcome, scenario);
  assert.match(i.snapshot.digest, /^[0-9a-f]{64}$/);
}
// Editing the process does not change a pinned item.
const edited = structuredClone((await ok("GET", `/processes/${checks.id}`)).graph);
edited.nodes.find((n) => n.id === "review").name = "Review the gaps again";
await ok("PATCH", `/processes/${checks.id}`, { graph: edited });
const pinned = await item(made.partial);
assert.equal(pinned.snapshot.graph.nodes.find((n) => n.id === "review").name, "Review gaps");
assert.equal(pinned.snapshot.processes[0].changed_since, true);
console.log("contracts: the four declared outcomes routed by the engine, pinned items kept their diagram after an edit");

// 2. Protected work: the worker dies right after the side effect. ---------------------------------
const ledger = path.join(dir, "ledger.txt");
const marker = path.join(dir, "posted.marker");
const pidFile = path.join(dir, "posted.pid");
const postCommand = [
  `echo $$ > '${pidFile}'`,
  `echo "$TG_OPERATION_ID $TG_VAR_AMOUNT" >> '${ledger}'`,
  `touch '${marker}'`,
  "sleep 30",
  `printf '{"tracegate_result":1,"operation_id":"%s","outcome":"posted","data":{}}' "$TG_OPERATION_ID" > "$TG_OUTPUT"`,
].join("\n");
const payments = await ok("POST", "/processes", {
  source: JSON.stringify({
    name: "Payments (e2e)",
    nodes: [
      { id: "start", kind: "bpmn:startEvent" },
      {
        id: "post",
        kind: "bpmn:task",
        name: "Post payment",
        run: { command: postCommand, pool: "pay", retries: 2, protected: true, result: { version: 1, outcomes: { posted: { exit_codes: [0] } } } },
      },
      { id: "after", kind: "bpmn:task", name: "After" },
      { id: "end", kind: "bpmn:endEvent" },
    ],
    edges: [
      { from: "start", to: "post" },
      { from: "post", to: "after" },
      { from: "after", to: "end" },
    ],
  }),
});
const pay = await ok("POST", "/items", { process_id: payments.id, name: "payment-7", variables: { amount: "100" } });
const startWorker = (name) => {
  const log = fs.openSync(path.join(dir, `${name}.log`), "w");
  const child = spawn(bin, ["worker", "--server", base, "--pool", "pay", "--name", name, "--poll-seconds", "0.2", "--lease-seconds", "2", "--workdir", path.join(dir, name)], {
    stdio: ["ignore", log, log],
  });
  children.push(child);
  return child;
};
const doomed = startWorker("pay-1");
await until("the side effect", () => fs.existsSync(marker));
doomed.kill("SIGKILL");
const inDoubt = await until("the job to be in doubt", async () => {
  const jobs = (await ok("GET", `/jobs?item_id=${pay.id}`)).jobs;
  return jobs[0]?.recovery === "unresolved" && jobs[0];
});
// Another worker comes along, and the server is asked to retry: nothing runs it again.
startWorker("pay-2");
const refused = await call("POST", `/jobs/${inDoubt.id}/retry`, {});
assert.equal(refused.status, 409, JSON.stringify(refused.body));
await sleep(3000);
assert.equal(fs.readFileSync(ledger, "utf8").trim().split("\n").length, 1, "no second write");
const detail = await ok("GET", `/jobs/${inDoubt.id}`);
assert.deepEqual(detail.recovery_actions, ["confirm", "retry", "block"]);
assert.equal(detail.attempts[0].status, "lost");
console.log(`protected: the worker was killed after the write; the job is in doubt (${detail.recovery_reason}), nobody ran it again`);

// 3. External actions over MCP and REST. -------------------------------------------------------------
const batches = await fromTemplate("External batch", "Nightly batches");
const night = await ok("POST", "/items", { process_id: batches.id, name: "night-1", variables: { suite: "nightly" } });
const mcp = new Client({ name: "tracegate-e2e-responder", version: "1.0.0" });
await mcp.connect(new StreamableHTTPClientTransport(new URL(base + "/mcp")));
const tool = async (name, args) => {
  const r = await mcp.callTool({ name, arguments: args });
  assert.ok(!r.isError, `${name}: ${JSON.stringify(r.content)}`);
  return r.structuredContent;
};
const { request } = await tool("external_claim", { owner: "scheduler", types: ["batch"] });
assert.deepEqual(request.input, { suite: "nightly" });
const ack = await ok("POST", `/external-requests/${request.id}/acknowledge`, { token: request.token, external_run_id: "nightly-4411" });
assert.equal(ack.request.status, "running");
const waiting = await item(night.id);
assert.equal(waiting.tracking.actions[0].performer, "external");
assert.equal(waiting.tracking.actions[0].request.external_run_id, "nightly-4411");
const workers = await ok("GET", "/workers");
assert.ok(workers.workers.every((w) => w.running.every((r) => r.item_id !== night.id)), "no worker holds the batch");

// 4. The browser: the pinned item, the request outside, the reconciliation. --------------------------
const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const page = await (await browser.newContext({ viewport: { width: 1600, height: 900 } })).newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
fs.mkdirSync(path.join(dir, "shots"), { recursive: true });
// The overview, while the payment is in doubt and the batch runs outside.
await page.goto(`${base}/`);
const tile = (label) => page.locator(".tile", { hasText: label }).locator(".tile-value");
await tile("In doubt").waitFor();
assert.equal(await tile("In doubt").innerText(), "1");
assert.equal(await tile("Waiting outside").innerText(), "1");
assert.ok((await page.locator(".pinned-mark").count()) >= 4, "the pinned checks carry the mark");
await page.screenshot({ path: path.join(dir, "shots", "reliable-overview.png") });

// The process editor: an external action with its contract, a protected command, pinning.
const drafted = await ok("POST", "/processes", {
  source: JSON.stringify({
    name: "Edited in the browser (e2e)",
    nodes: [
      { id: "start", kind: "bpmn:startEvent" },
      { id: "ask", kind: "bpmn:task", name: "Ask outside" },
      { id: "charge", kind: "bpmn:task", name: "Charge", run: { command: "true" } },
      { id: "end", kind: "bpmn:endEvent" },
    ],
    edges: [
      { from: "start", to: "ask" },
      { from: "ask", to: "charge" },
      { from: "charge", to: "end" },
    ],
  }),
});
const saved = async (what, probe) => until(what, async () => probe((await ok("GET", `/processes/${drafted.id}`)).graph));
const nodeOf = (g, id) => g.nodes.find((n) => n.id === id);
await page.goto(`${base}/processes/${drafted.id}`);
await page.locator(".tg-node", { hasText: "Ask outside" }).first().click();
await page.locator(".field", { hasText: "Performed by" }).locator("select").selectOption("external");
await page.locator(".field", { hasText: "Type" }).locator("input").fill("batch");
await page.getByText("Add an outcome").click();
await page.locator(".contract-table input").nth(0).fill("proven");
await page.locator(".contract-table input").nth(1).fill("report");
const ask = await saved("the external action", (g) => {
  const n = nodeOf(g, "ask");
  return n.data?.external?.type === "batch" && n.data.external.result?.outcomes?.proven && n;
});
assert.equal(ask.run, undefined);
assert.deepEqual(ask.data.external.result.outcomes.proven.evidence, ["report"]);
await page.locator(".tg-node", { hasText: "Charge" }).first().click();
const protect = page.locator(".check-field", { hasText: "Protected" }).locator("input");
assert.ok(await protect.isDisabled(), "no protection without a contract");
await page.getByText("Add an outcome").click();
await page.locator(".contract-table input").nth(0).fill("charged");
await protect.check();
const charge = await saved("the protected command", (g) => nodeOf(g, "charge").run?.protected && nodeOf(g, "charge"));
assert.deepEqual(charge.run.result.outcomes.charged.exit_codes, [0]);
await page.locator(".react-flow__pane").click({ position: { x: 20, y: 300 } });
await page.locator(".check-field", { hasText: "Pin new items" }).locator("input").check();
await until("pinning", async () => (await ok("GET", `/processes/${drafted.id}`)).pin_items === true);
await page.screenshot({ path: path.join(dir, "shots", "reliable-editor.png") });

await page.goto(`${base}/items/${made.partial}`);
await page.getByText("Pinned").first().waitFor();
await page.getByText(/Edited since/).waitFor();
assert.equal(await page.locator(".canvas").getByText("Review the gaps again").count(), 0, "the pinned diagram is shown");
await page.screenshot({ path: path.join(dir, "shots", "reliable-pinned.png") });

await page.goto(`${base}/items/${night.id}`);
await page.getByText("Running outside").waitFor();
await page.getByText("nightly-4411").first().waitFor();
await page.screenshot({ path: path.join(dir, "shots", "reliable-external.png") });

await page.goto(`${base}/items/${pay.id}`);
await page.getByText("In doubt: it may have had its effect.").waitFor();
await page.getByText("Confirm what it did").waitFor();
// Evidence of the ledger, then a confirmation with the result that was found.
const evidence = await ok("POST", "/documents", { item_id: pay.id, name: "ledger.txt", text: fs.readFileSync(ledger, "utf8") });
await page.reload();
await page.getByText("Confirm what it did").waitFor();
await page.getByRole("textbox", { name: "Who decides" }).fill("ana");
await page.getByPlaceholder("What you checked, and what it showed").fill("The ledger holds the posting of this operation.");
await page.getByPlaceholder("role, e.g. ledger").fill("ledger");
await page.getByLabel("Document", { exact: true }).selectOption(evidence.id);
await page.screenshot({ path: path.join(dir, "shots", "reliable-reconcile.png") });
await page.getByText("Record the decision").click();
await until("the confirmation", async () => current(await item(pay.id))[0] === "after");
const confirmed = await ok("GET", `/jobs/${inDoubt.id}`);
assert.equal(confirmed.recovery, "confirmed");
assert.equal(confirmed.recoveries[0].actor, "ana");
assert.deepEqual(errors, [], "no errors in the page");
await browser.close();

// The responder answers the batch over MCP; the same answer again over REST gets the same receipt.
const submit = {
  request_id: request.id,
  token: request.token,
  operation_id: request.operation_id,
  result: { tracegate_result: 1, operation_id: request.operation_id, outcome: "unproven", data: { failures: 2 } },
};
const answer = await tool("external_submit", submit);
assert.equal(answer.accepted, true, JSON.stringify(answer));
const replay = await ok("POST", `/external-requests/${request.id}/submit`, submit);
assert.equal(replay.duplicate, true);
assert.deepEqual(current(await item(night.id)), ["triage"]);
await mcp.close();
console.log("external: taken over MCP, acknowledged and answered, replayed over REST; the UI showed the request and settled the payment");
children.forEach((c) => c.kill("SIGTERM"));
// The command of the killed worker outlived it (see the README); it is stopped here, with its group.
try {
  process.kill(-Number(fs.readFileSync(pidFile, "utf8").trim()), "SIGKILL");
} catch {}
