// Bypass of a mandatory step through the running desktop: off until a setting allows it; then
// asked for with a reason, confirmed by typing the step's name, approved in a separate step. The
// step shows as bypassed, never accepted, on the item page, the diagram, the report and in the
// published viewer. With "another person" approving, a desktop with no one else says it cannot,
// before anything is written; named people with a role approve.
//   node --import ./auth.mjs bypass.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const service = process.env.E2E_SHARE_URL;
assert.ok(service, "run.sh starts the publication service and sets E2E_SHARE_URL");
const shots = `${process.env.E2E_DIR ?? "/tmp"}/shots`;
const raw = (method, path, body) =>
  fetch(`${base}/api${path}`, { method, headers: { "content-type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
const json = async (method, path, body) => {
  const response = await raw(method, path, body);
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
const project = await json("POST", "/projects", { name: `Bypass ${tag}` });
const type = `bypass_${tag}`;
const proc = await json("POST", "/processes", {
  project_id: project.id,
  source: `name: Release ${tag}
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: check, kind: "bpmn:task", name: Check the build, data: { external: { type: ${type}, result: { version: 1, outcomes: { pass: {}, fail: {} } } }, mandatory: { accept: [pass] } } }
  - { id: ship, kind: "bpmn:task", name: Ship, trigger: manual, data: { requires: [check] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: ship }
  - { from: ship, to: end }
`,
});
/** A run whose check failed: Ship waits, blocked. */
const failedRun = async (name) => {
  const item = await json("POST", "/items", { process_id: proc.id, name });
  const { request } = await until("the check's request", async () => {
    const r = await json("POST", "/external-requests/claim", { owner: "e2e", types: [type] });
    return r.request ? r : null;
  });
  await json("POST", `/external-requests/${request.id}/submit`, {
    token: request.token,
    operation_id: request.operation_id,
    result: { tracegate_result: 1, operation_id: request.operation_id, definition_digest: request.definition_digest, outcome: "fail", data: {} },
  });
  const view = await json("GET", `/items/${item.id}`);
  assert.equal(view.gates.gates.find((g) => g.node_id === "ship").state, "blocked", JSON.stringify(view.gates));
  return item;
};
const first = await failedRun(`first ${tag}`);

// Off until a setting allows it.
const refused = await raw("POST", `/items/${first.id}/bypass`, { node_id: "check", reason: "x" });
assert.equal(refused.status, 403);

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 1100 } });
await signIn(context);
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
await page.goto(`${base}/`);
await page.fill(".actor input", "pl-e2e");
// The project's settings, by a person.
await page.goto(`${base}/bypass`);
const settings = page.getByRole("region", { name: "Bypass settings" });
await settings.getByRole("heading", { name: `Bypass: ${project.name}` }).waitFor();
await settings.getByLabel("Project bypass").selectOption("allowed");
await until("the setting", async () => (await json("GET", `/projects/${project.id}/bypass`)).bypass === "allowed");

// 1. Bypass, with a reason.
await page.goto(`${base}/items/${first.id}`);
const panel = page.getByRole("region", { name: "Bypass" });
await panel.getByText("Check the build holds the run back").waitFor();
await panel.getByRole("button", { name: "Bypass…" }).click();
await panel.getByLabel(/Why should the run go on/).fill("the checker is down; checked by hand on the release branch");
await panel.getByRole("button", { name: "Ask for the bypass" }).click();
await panel.getByText("asked for: to be confirmed").waitFor();
// 2. Confirmed by typing the step's name: nothing else will do.
const confirm = panel.getByRole("button", { name: "I understand, confirm the bypass" });
await panel.getByLabel("Step name").fill("check the build");
assert.equal(await confirm.isDisabled(), true, "a name typed differently does not confirm");
await panel.getByLabel("Step name").fill("Check the build");
await confirm.click();
await panel.getByText("confirmed: to be approved").waitFor();
let view = await json("GET", `/items/${first.id}`);
assert.equal(view.gates.gates.find((g) => g.node_id === "ship").state, "blocked", "confirmed is not approved: the run still waits");
await page.screenshot({ path: `${shots}/bypass-confirmed.png`, fullPage: true });
// 3. Approved, by the same person, in a step of its own.
await panel.getByRole("button", { name: "Approve the bypass" }).click();
const checks = page.getByRole("region", { name: "Mandatory checks" });
await checks.getByText("bypassed, not accepted").waitFor();
view = await json("GET", `/items/${first.id}`);
assert.equal(view.gates.gates.find((g) => g.node_id === "check").state, "bypassed");
assert.notEqual(view.gates.gates.find((g) => g.node_id === "ship").state, "blocked");
assert.equal(view.gates.bypasses[0].requested_by, "pl-e2e");
// The diagram says so on the step.
await page.locator(".react-flow__node").filter({ hasText: "Check the build" }).getByText("bypassed").waitFor();
await page.screenshot({ path: `${shots}/bypass-approved.png`, fullPage: true });

// Another person approves: with no one else named, the desktop says it cannot, before a reason is written.
await page.goto(`${base}/bypass`);
await settings.getByLabel("Bypass approval").selectOption("another_person");
await settings.getByText("a bypass cannot be approved here").waitFor();
const second = await failedRun(`second ${tag}`);
await page.goto(`${base}/items/${second.id}`);
await panel.getByText("it cannot be approved here").waitFor();
assert.equal(await panel.getByRole("button", { name: "Bypass…" }).isDisabled(), true);
// Bob is named as an approver: now it can.
await page.goto(`${base}/bypass`);
await settings.getByLabel("Person's name").fill("Bob");
await settings.getByLabel("Role").selectOption("approver");
await settings.getByRole("button", { name: "Name them" }).click();
await settings.getByRole("cell", { name: "Bob" }).waitFor();
await page.goto(`${base}/items/${second.id}`);
await panel.getByRole("button", { name: "Bypass…" }).click();
await panel.getByLabel(/Why should the run go on/).fill("signed off on paper by the release manager");
await panel.getByRole("button", { name: "Ask for the bypass" }).click();
await panel.getByLabel("Step name").fill("Check the build");
await panel.getByRole("button", { name: "I understand, confirm the bypass" }).click();
await panel.getByText("Waiting for another person with the owner or approver role").waitFor();
assert.equal(await panel.getByRole("button", { name: "Approve the bypass" }).count(), 0, "the one who asked does not approve");
// Bob, at the same desktop, approves.
await page.fill(".actor input", "Bob");
await page.reload();
await panel.getByRole("button", { name: "Approve the bypass" }).click();
await checks.getByText("bypassed, not accepted").waitFor();
view = await json("GET", `/items/${second.id}`);
const decided = view.gates.bypasses[0];
assert.deepEqual([decided.approval, decided.confirmed_by, decided.decided_by], ["another_person", "pl-e2e", "Bob"]);

// The report counts both apart: bypassed, never accepted.
const report = await json("GET", `/reports/campaign?project_id=${project.id}`);
assert.equal(report.totals.counts["obligations.bypassed"], 2, JSON.stringify(report.totals.counts));
assert.equal(report.totals.counts["obligations.accepted"] ?? 0, 0);

// Published: the viewer shows the bypasses and the step as bypassed.
await json("PUT", `/projects/${project.id}/sharing`, { service_url: service });
await json("POST", `/projects/${project.id}/sharing/publish`, {});
await until("the revision", async () => (await json("GET", `/projects/${project.id}/sharing`)).last_published?.revision >= 1);
const link = await json("POST", `/projects/${project.id}/sharing/links`, { label: "reader" });
const outsider = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
const viewer = await outsider.newPage();
viewer.on("pageerror", (e) => errors.push(String(e)));
await viewer.goto(link.address);
await viewer.waitForLoadState("networkidle");
const at = new URL(viewer.url());
at.searchParams.set("project", project.id);
at.searchParams.set("item", first.id);
await viewer.goto(at.href);
const published = viewer.getByRole("list", { name: "Bypasses" });
await published.getByText("signed").or(published.getByText("checked by hand")).first().waitFor();
assert.match(await published.innerText(), /Check the build: approved/);
assert.match(await published.innerText(), /no key was asked for: names as typed/, "the viewer says no key was touched");
assert.match(await viewer.locator("body").innerText(), /Check the build: bypassed/);
await viewer.screenshot({ path: `${shots}/bypass-viewer.png`, fullPage: true });

assert.deepEqual(errors, []);
await browser.close();
console.log("bypass: off until allowed; asked, confirmed by name, approved in its own step; another person approves; bypassed, never accepted, everywhere");
