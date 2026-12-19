// The proof of a run, end to end:
// - the item page exports it (Export proof), and `tracegate verify` says it holds;
// - edited, it no longer holds, and verify says which entry;
// - the project is published; the viewer offers the journal heads the service kept, and the proof
//   holds against them; cut short (its own head made to fit), it holds alone but not against them;
// - the running workspace's database verifies too.
//   node --import ./auth.mjs proof.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const service = process.env.E2E_SHARE_URL;
const bin = process.env.E2E_BIN;
assert.ok(service && bin, "run.sh starts the publication service and sets E2E_SHARE_URL and E2E_BIN");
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
const verify = (...args) => {
  const r = spawnSync(bin, ["verify", ...args], { encoding: "utf8" });
  return { status: r.status, out: `${r.stdout}${r.stderr}` };
};

const tag = Date.now().toString(36);
const project = await json("POST", "/projects", { name: `Proof ${tag}` });
const process_ = await json("POST", "/processes", {
  project_id: project.id,
  source: JSON.stringify({
    name: `Signed off ${tag}`,
    nodes: [
      { id: "start", kind: "bpmn:startEvent" },
      { id: "review", kind: "bpmn:task", name: "Review" },
      { id: "sign", kind: "bpmn:task", name: "Sign off" },
      { id: "end", kind: "bpmn:endEvent" },
    ],
    edges: [
      { from: "start", to: "review" },
      { from: "review", to: "sign" },
      { from: "sign", to: "end" },
    ],
  }),
});
const item = await json("POST", "/items", { process_id: process_.id, name: `contract ${tag}` });
await json("POST", `/items/${item.id}/states/close`, { node_id: "review", actor: "ana" });

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1400, height: 950 }, acceptDownloads: true });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
await page.goto(`${base}/items/${item.id}`);
const [download] = await Promise.all([page.waitForEvent("download"), page.getByRole("button", { name: "Export proof" }).click()]);
assert.match(download.suggestedFilename(), /^proof-contract-.*\.json$/);
const proofPath = `${dir}/proof-${tag}.json`;
await download.saveAs(proofPath);
const proof = JSON.parse(readFileSync(proofPath, "utf8"));
assert.equal(proof.format, "tracegate-proof");
assert.equal(proof.item.id, item.id);

let r = verify(proofPath);
assert.equal(r.status, 0, r.out);
assert.match(r.out, /ok: nothing was changed, removed, moved or added/);

// Edited: who advanced it.
const at = proof.chain.findIndex((e) => typeof e.body === "string" && e.body.includes('"actor":"ana"'));
assert.ok(at >= 0, "closing the review as ana is in the proof");
const edited = structuredClone(proof);
edited.chain[at].body = edited.chain[at].body.replace('"actor":"ana"', '"actor":"bob"');
writeFileSync(`${dir}/proof-edited-${tag}.json`, JSON.stringify(edited));
r = verify(`${dir}/proof-edited-${tag}.json`);
assert.equal(r.status, 1, r.out);
assert.match(r.out, new RegExp(`not ok: project ${project.id}: entry ${proof.chain[at].n} \\(the bundle's entry #${at + 1}\\) was changed`), r.out);

// Published: the service keeps the end of the journal each revision carried.
await json("PUT", `/projects/${project.id}/sharing`, { service_url: service });
await json("POST", `/projects/${project.id}/sharing/publish`);
await until("the revision to be shown", async () => (await json("GET", `/projects/${project.id}/sharing`)).last_published);
const link = await json("POST", `/projects/${project.id}/sharing/links`, { label: "proof" });
const outsider = await browser.newContext({ acceptDownloads: true });
const viewer = await outsider.newPage();
viewer.on("pageerror", (e) => errors.push(String(e)));
await viewer.goto(link.address);
await viewer.getByRole("button", { name: "Everything in this revision" }).click();
const heads = viewer.getByRole("region", { name: "Journal heads" });
await heads.getByRole("table").waitFor();
const [headsDownload] = await Promise.all([viewer.waitForEvent("download"), heads.getByRole("button", { name: "Download the journal heads" }).click()]);
const headsPath = `${dir}/heads-${tag}.json`;
await headsDownload.saveAs(headsPath);
const kept = JSON.parse(readFileSync(headsPath, "utf8")).heads;
assert.equal(kept.length, 1, JSON.stringify(kept));
await viewer.screenshot({ path: `${shots}/proof-viewer.png`, fullPage: true });

// The proof exported now goes on past what was published, through it.
const [later] = await Promise.all([page.waitForEvent("download"), page.getByRole("button", { name: "Export proof" }).click()]);
const laterPath = `${dir}/proof-later-${tag}.json`;
await later.saveAs(laterPath);
r = verify(laterPath, "--heads", headsPath);
assert.equal(r.status, 0, r.out);
assert.match(r.out, /1 published head/);

// Cut before what was published, with its own head made to fit: alone it holds, not against the heads.
const full = JSON.parse(readFileSync(laterPath, "utf8"));
const cut = structuredClone(full);
cut.chain = cut.chain.filter((e) => e.n < kept[0].n);
const last = cut.chain[cut.chain.length - 1];
cut.head = { project_id: project.id, n: last.n, hash: last.hash };
writeFileSync(`${dir}/proof-cut-${tag}.json`, JSON.stringify(cut));
assert.equal(verify(`${dir}/proof-cut-${tag}.json`).status, 0);
r = verify(`${dir}/proof-cut-${tag}.json`, "--heads", headsPath);
assert.equal(r.status, 1, r.out);
assert.match(r.out, /entries were removed from its end/);

// The workspace itself, while it runs.
r = verify(process.env.E2E_DATA_DIR);
assert.equal(r.status, 0, r.out);
assert.match(r.out, /rows checked against it/);

assert.deepEqual(errors, []);
await browser.close();
console.log("proof: exported, verified, an edit and a cut end found; heads kept by the service and offered by the viewer");
