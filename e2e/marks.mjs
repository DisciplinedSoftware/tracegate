// What a published revision says about work under way, against a real publication service:
// - a strict check runs as a command, leaves an artifact, and goes stale when its input is replaced;
// - two items write the same bench: one holds its lock, the other waits for it;
// - the desktop's item page marks the lock and the stale result on the diagram, and the viewer
//   says the same of the same steps, as of when the revision was taken;
// - in the viewer a step opens its runs, each attempt lists what it produced (downloadable when
//   published, else why not: a file over the project's limit, set on the Sharing page, is listed,
//   not sent), and a receipt opens the attempt that made it.
//   node --import ./auth.mjs marks.mjs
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
const type = `bench_${tag}`;
const project = await json("POST", "/projects", { name: `Marks ${tag}` });
// The build writes a log as its artifact and names it in its result.
const builds = `echo "built from $TG_VAR_BASELINE" > "$TG_ARTIFACTS/build.log"; printf '{"tracegate_result":1,"operation_id":"%s","definition_digest":"%s","outcome":"pass","data":{},"evidence":[{"role":"log","artifact":"build.log"}]}' "$TG_OPERATION_ID" "$TG_DEFINITION_DIGEST" > "$TG_OUTPUT"`;
const process_ = await json("POST", "/processes", {
  project_id: project.id,
  source: JSON.stringify({
    name: "Bench",
    nodes: [
      { id: "start", kind: "bpmn:startEvent" },
      {
        id: "build",
        kind: "bpmn:task",
        name: "Build",
        run: { command: builds, result: { version: 1, outcomes: { pass: { exit_codes: [0] } } } },
        data: { mandatory: { accept: ["pass"], inputs: ["baseline"] } },
      },
      {
        id: "bench",
        kind: "bpmn:task",
        name: "Run on the bench",
        data: { external: { type, resources: [{ key: `name:bench-${tag}`, mode: "write" }], result: { version: 1, outcomes: { done: {} } } } },
      },
      { id: "end", kind: "bpmn:endEvent" },
    ],
    edges: [
      { from: "start", to: "build" },
      { from: "build", to: "bench" },
      { from: "bench", to: "end" },
    ],
  }),
});
const one = await json("POST", "/items", { process_id: process_.id, name: "first board", variables: { baseline: "b1" } });
const two = await json("POST", "/items", { process_id: process_.id, name: "second board", variables: { baseline: "b1" } });
for (const it of [one, two]) {
  await until(`${it.name} at the bench`, async () => (await json("GET", `/items/${it.id}`)).tracking.current.some((v) => v.node_id === "bench"));
}
// The first board takes the bench; the second waits for it.
const { request } = await json("POST", "/external-requests/claim", { owner: "e2e", types: [type] });
assert.equal(request.item_id, one.id, JSON.stringify(request));
const locks = await json("GET", `/resources?item_id=${two.id}`);
assert.equal(locks.waiting[0]?.node_id, "bench", JSON.stringify(locks));
// The first board's build is worked out from a baseline that is replaced: its result goes stale.
await json("PATCH", `/items/${one.id}`, { variables: { baseline: "b2" } });
assert.equal((await json("GET", `/items/${one.id}`)).gates.gates.find((g) => g.node_id === "build").state, "stale");

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
const says = (p, id) => p.locator(`.react-flow__node[data-id="${id}"] .tg-node`).getAttribute("aria-description");
// The desktop: the first board holds the bench and its build is stale; the second waits.
await page.goto(`${base}/items/${one.id}`);
await page.waitForFunction(() => /holds/.test(document.querySelector('.react-flow__node[data-id="bench"] .tg-node')?.getAttribute("aria-description") ?? ""));
const desk = { build: await says(page, "build"), bench: await says(page, "bench") };
assert.match(desk.build, /↻ stale: /, JSON.stringify(desk));
assert.match(desk.bench, new RegExp(`🔒 holds name:bench-${tag} \\(write\\)`), JSON.stringify(desk));
await page.locator('.react-flow__node[data-id="build"] .badge.mark-stale').waitFor();
await page.goto(`${base}/items/${two.id}`);
await page.waitForFunction(() => /waits/.test(document.querySelector('.react-flow__node[data-id="bench"] .tg-node')?.getAttribute("aria-description") ?? ""));
const deskTwo = await says(page, "bench");
assert.match(deskTwo, /🔒 waits: .*held \(write\) by 'Run on the bench' of 'first board'/, deskTwo);

// Published as it is now, with files up to 100 bytes: the build's log goes, the worker's own
// record of the attempt (500 bytes) is listed but not sent.
await json("PUT", `/projects/${project.id}/sharing`, { service_url: service });
await page.goto(`${base}/sharing`);
await page.getByLabel("Largest file published (MB)").fill(String(100 / 1048576));
await page.getByRole("button", { name: "Save", exact: true }).click();
await until("the limit to be kept", async () => (await json("GET", `/projects/${project.id}/sharing`)).max_file_bytes === 100);
await json("POST", `/projects/${project.id}/sharing/publish`);
await until("the revision to be shown", async () => (await json("GET", `/projects/${project.id}/sharing`)).last_published);
const link = await json("POST", `/projects/${project.id}/sharing/links`, { label: "marks" });

const outsider = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
const viewer = await outsider.newPage();
viewer.on("pageerror", (e) => errors.push(String(e)));
await viewer.goto(link.address);
const step = (name) => viewer.locator(`g[aria-label^="${name}"]`).first();
await viewer.getByRole("button", { name: "first board" }).click();
await viewer.getByRole("img", { name: "Process diagram" }).waitFor();
await viewer.waitForFunction(() => !!document.querySelector('g[aria-label^="Run on the bench"][aria-description]'));
// The same words as the desktop's, for the same steps.
assert.equal(await step("Build").getAttribute("aria-description"), desk.build);
assert.equal(await step("Run on the bench").getAttribute("aria-description"), desk.bench);
const locksTable = viewer.getByRole("table", { name: "Locks" });
await locksTable.getByText(`name:bench-${tag} (write)`).waitFor();

// A step opens its runs; the attempt lists its artifact, downloadable.
await viewer.getByRole("link", { name: "Runs of Build" }).click();
const runs = viewer.getByRole("region", { name: "Runs of Build" });
await runs.waitFor();
assert.equal(await viewer.evaluate(() => document.activeElement?.getAttribute("aria-label")), "Runs of Build", "the runs have the focus");
const artifact = runs.getByRole("link", { name: "build.log" });
const [download] = await Promise.all([viewer.waitForEvent("download"), artifact.click()]);
let bytes = "";
for await (const chunk of await download.createReadStream()) bytes += chunk;
assert.equal(bytes, "built from b1\n");
await viewer.getByText(/build run 1 attempt 1\.log \(over the 100 B limit, not published\)/).waitFor();
// The stale receipt opens the attempt that made it.
const receipts = viewer.getByRole("table", { name: "Receipts" });
await receipts.getByRole("cell", { name: "↻ stale" }).waitFor();
await receipts.getByRole("button", { name: "attempt 1" }).click();
assert.match(await viewer.evaluate(() => document.activeElement?.id ?? ""), /^attempt-/, "the attempt has the focus");

// The second board waits for the bench, in the viewer too.
await viewer.getByRole("button", { name: "second board" }).click();
await viewer.waitForFunction(() => /waits/.test(document.querySelector('g[aria-label^="Run on the bench"]')?.getAttribute("aria-description") ?? ""));
assert.equal(await step("Run on the bench").getAttribute("aria-description"), deskTwo);
await viewer.screenshot({ path: `${shots}/marks-viewer.png`, fullPage: true });

assert.deepEqual(errors, []);
await browser.close();
console.log("marks: locks and stale results marked alike on the desktop and in the viewer; steps open their runs and artifacts");
