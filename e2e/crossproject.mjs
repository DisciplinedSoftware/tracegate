// A report across projects: on the desktop (every project of this computer, merged) and on the
// publication service (every project the reader holds a link to, merged by the service from what
// each published); a run of another project opens in the viewer; a revoked link drops its project.
//   node --import ./auth.mjs crossproject.mjs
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
// Two projects, each with a process of one person's step: two runs in the first, one in the second.
const made = [];
for (const [name, runs] of [
  [`North ${tag}`, 2],
  [`South ${tag}`, 1],
]) {
  const project = await json("POST", "/projects", { name });
  const process = await json("POST", "/processes", {
    project_id: project.id,
    source: JSON.stringify({
      name: `Review ${tag}`,
      nodes: [
        { id: "start", kind: "bpmn:startEvent" },
        { id: "review", kind: "bpmn:task", name: "Review", data: { task_type: "user" } },
        { id: "end", kind: "bpmn:endEvent" },
      ],
      edges: [
        { from: "start", to: "review" },
        { from: "review", to: "end" },
      ],
    }),
  });
  const items = [];
  for (let n = 1; n <= runs; n++) {
    const item = await json("POST", "/items", { process_id: process.id, name: `${name} run ${n}` });
    await json("POST", `/items/${item.id}/states/close`, { node_id: "review" });
    items.push(item);
  }
  made.push({ project, items });
}
const [north, south] = made;

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), north.project.id);
await signIn(context);
const errors = [];
const page = await context.newPage();
page.on("pageerror", (e) => errors.push(String(e)));
// The desktop: every project of this computer, each group naming its project.
await page.goto(`${base}/campaigns`);
await page.getByLabel("Report on").selectOption("*");
for (const { project } of made) await page.getByText(`${project.name} / Review ${tag}`).first().waitFor();
await page.screenshot({ path: `${shots}/crossproject-desktop.png`, fullPage: true });

// Both published, a link to each opened in one browser.
const links = [];
for (const { project } of made) {
  await json("PUT", `/projects/${project.id}/sharing`, { service_url: service });
  await json("POST", `/projects/${project.id}/sharing/publish`, {});
  await until(`${project.name}'s revision`, async () => (await json("GET", `/projects/${project.id}/sharing`)).last_published?.revision >= 1);
  links.push(await json("POST", `/projects/${project.id}/sharing/links`, { label: "reader" }));
}
const reader = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
const viewer = await reader.newPage();
viewer.on("pageerror", (e) => errors.push(String(e)));
for (const link of links) {
  await viewer.goto(link.address);
  await viewer.getByRole("button", { name: "All your projects" }).waitFor();
}
// Shown from the second project: both projects' runs, merged by the service.
await viewer.getByRole("button", { name: "All your projects" }).click();
await viewer.waitForFunction(() => location.search.includes("view=projects"));
const runs = viewer.getByRole("definition").filter({ hasText: / started, / });
await runs.filter({ hasText: "3 (3 started, 0 called)" }).waitFor();
await viewer.getByLabel("Coverage").waitFor();
for (const { project } of made) await viewer.getByText(`${project.name} / Review ${tag}`).first().waitFor();
await viewer.getByRole("note").filter({ hasText: north.project.name }).filter({ hasText: south.project.name }).waitFor();
await viewer.screenshot({ path: `${shots}/crossproject-viewer.png`, fullPage: true });
// A run of the other project opens in the viewer, in its project.
const northGroup = viewer.getByRole("region", { name: new RegExp(`^${north.project.name} / Review`) });
await northGroup.getByLabel("Runs: 2").first().click();
await northGroup.getByRole("link", { name: `${north.project.name} run 1` }).click();
await viewer.waitForFunction((want) => location.search.includes(`project=${want}`), north.project.id);
await viewer.waitForFunction((want) => location.search.includes(`item=${want}`), north.items[0].id);
await viewer.getByRole("table", { name: "History" }).waitFor();

// The second project's link revoked: the merge holds the first project only.
await json("DELETE", `/projects/${south.project.id}/sharing/links/${links[1].id}`);
await viewer.getByRole("button", { name: "All your projects" }).click();
await runs.filter({ hasText: "2 (2 started, 0 called)" }).waitFor();
assert.equal(await viewer.getByText(`${south.project.name} / Review ${tag}`).count(), 0, "nothing of the revoked project");

assert.deepEqual(errors, []);
await browser.close();
console.log("crossproject: the desktop merges its projects, the service merges the reader's; another project's run opens; a revoked link drops its project");
