// Projects and campaigns in the browser:
//   node --import ./auth.mjs projects.mjs
// Expects the desktop at TRACEGATE_URL with its seeded workspace (run.sh). A new project starts
// empty and owns what is made in it; an item joins a campaign made on the spot; switching back
// shows the first project's processes only; a call activity of a template offers the processes of
// the project that is chosen; what a project's processes need and this machine lacks is said.
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const api = async (path, init) => {
  const response = await fetch(`${base}/api${path}`, init);
  const body = await response.json();
  assert.ok(response.ok, `${path}: ${JSON.stringify(body)}`);
  return body;
};
const post = (path, body) => api(path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 900 } });
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
page.on("pageerror", (e) => errors.push(String(e)));
const switcher = page.getByLabel("Project", { exact: true });

const { projects, default_project_id: first } = await api("/projects");
const firstName = projects.find((p) => p.id === first).name;
const theirs = (await api(`/processes?kind=process&project_id=${first}`)).processes;
assert.ok(theirs.length > 0, "the first project has processes from the earlier checks");

// A new project, made from the switcher, starts empty.
await page.goto(`${base}/processes`);
await page.waitForSelector(".card");
assert.equal(await switcher.locator("option:checked").innerText(), firstName);
await switcher.selectOption("+");
const projectName = `Mesh port ${Date.now().toString(36)}`;
await page.getByPlaceholder("e.g. Solver port").fill(projectName);
await page.getByRole("button", { name: "Create" }).click();
await page.waitForSelector("text=No processes yet.");
const made = (await api("/projects")).projects.find((p) => p.name === projectName);
assert.ok(made, "the project was created");
assert.equal(await switcher.inputValue(), made.id);
await page.goto(`${base}/`);
await page.waitForSelector(".workers-panel");
assert.equal((await api(`/reports/overview?project_id=${made.id}`)).items.length, 0);
assert.equal(await page.locator("tbody tr", { hasText: theirs[0].name }).count(), 0, "the status page shows only this project");

// A process made in it belongs to it.
await page.goto(`${base}/processes`);
await page.getByRole("button", { name: "New process" }).click();
await page.getByText("In the project").waitFor();
await page.getByLabel("A blank diagram").check();
await page.getByPlaceholder("e.g. Port of the solver library").fill("Mesh intake");
await page.getByRole("button", { name: "Create" }).click();
await page.waitForURL(/\/processes\/[^/]+$/);
const intake = (await api(`/processes?kind=process&project_id=${made.id}`)).processes.filter((p) => p.name === "Mesh intake");
assert.deepEqual(intake.map((p) => p.name), ["Mesh intake"]);
assert.equal(intake[0].project_id, made.id);

// An item joins a campaign made on the spot (the blank diagram gets a start first).
await api(`/processes/${intake[0].id}`, {
  method: "PATCH",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ graph: { nodes: [{ id: "start", kind: "bpmn:startEvent", name: "Received" }], edges: [] } }),
});
await page.reload();
await page.getByRole("tab", { name: /Items/ }).click();
page.once("dialog", (d) => d.accept("Spring run"));
await page.getByLabel("Campaign").selectOption("+");
await page.waitForFunction(() => document.querySelector("select[aria-label=Campaign] option:checked")?.textContent === "Spring run");
await page.getByLabel("Item name").fill("mesh-1");
await page.getByRole("button", { name: "Register item" }).click();
await page.getByRole("link", { name: "mesh-1" }).waitFor();
const [campaign] = await api(`/projects/${made.id}/campaigns`).then((r) => r.campaigns);
assert.equal(campaign.name, "Spring run");
const [registered] = (await api(`/items?process_id=${intake[0].id}`)).items;
assert.equal(registered.campaign_id, campaign.id);

// What a process of this project needs and this machine lacks is said on the status page.
await post("/processes", {
  project_id: made.id,
  source: `
name: Mesh check
nodes:
  - id: check
    kind: bpmn:task
    name: Check mesh
    data: { task_type: script, script: "print(1)", script_format: python, interpreter: tracegate-no-such-interpreter }
`,
});
await page.goto(`${base}/`);
const banner = page.locator(".banner.dependencies");
await banner.waitFor();
assert.match(await banner.innerText(), /Program tracegate-no-such-interpreter: 'tracegate-no-such-interpreter' is not on the PATH[\s\S]*Mesh check \(Check mesh, runs a script\)/);
await switcher.selectOption(first);
await page.waitForFunction(() => !document.querySelector(".banner.dependencies")?.textContent?.includes("tracegate-no-such-interpreter"));
await switcher.selectOption(made.id);

// Back to the first project: its processes, and not the new one.
await page.goto(`${base}/processes`);
await switcher.selectOption(first);
await page.getByRole("link", { name: theirs[0].name }).first().waitFor();
assert.equal(await page.getByRole("link", { name: "Mesh intake" }).count(), 0);

// A template's call activity offers the processes of the chosen project.
const template = await post("/processes", {
  is_template: true,
  source: `
name: Calling template
nodes:
  - { id: hand, kind: "bpmn:callActivity", name: Hand on }
`,
});
assert.equal(template.project_id, null);
const offered = async () => {
  await page.goto(`${base}/processes/${template.id}`);
  await page.locator(".tg-node", { hasText: "Hand on" }).first().click();
  const select = page.locator(".field:has(> span:text-is('Process')) select");
  await select.waitFor();
  await page.waitForTimeout(300); // the list of processes arrives after the panel
  return select.locator("option").allInnerTexts();
};
let names = await offered();
assert.ok(names.includes(theirs[0].name), `the first project's processes are offered: ${names}`);
assert.ok(!names.includes("Mesh intake"));
await switcher.selectOption(made.id);
names = await offered();
assert.deepEqual(names.filter((n) => !n.startsWith("None")).sort(), ["Mesh check", "Mesh intake"], "and those of the project chosen instead");
await switcher.selectOption(first);

assert.deepEqual(errors, [], "the pages log no errors");
await browser.close();
console.log("projects: ok (a new project starts empty and owns its process; an item joined a campaign; a template's call offers the chosen project's processes)");
