// Stored content through the running desktop: a file streamed in as a resumable upload (a part
// from the wrong offset refused, the rest sent from where it stopped), its digest checked,
// recorded as a document and read back by range; then the Storage panel on the Status page with
// its dry-run cleanup.
//   node --import ./auth.mjs storage.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const shots = `${process.env.E2E_DIR ?? "/tmp"}/shots`;
const call = async (method, path, body, headers = {}) => {
  const raw = body instanceof Uint8Array;
  const response = await fetch(`${base}/api${path}`, {
    method,
    headers: raw ? headers : { "content-type": "application/json", ...headers },
    body: body === undefined ? undefined : raw ? body : JSON.stringify(body),
  });
  return { status: response.status, body: await response.text() };
};
const json = async (method, path, body) => {
  const r = await call(method, path, body);
  assert.ok(r.status < 300, `${method} ${path}: ${r.status} ${r.body}`);
  return r.body ? JSON.parse(r.body) : null;
};

// Something to attach it to.
const process_ = await json("POST", "/processes", {
  source: `name: Stored ${Date.now().toString(36)}\nnodes:\n  - { id: look, kind: "bpmn:task", name: Look }\n`,
});
const item = await json("POST", "/items", { process_id: process_.id, name: "with a large file" });

// 3 MiB in two parts.
const content = new Uint8Array(3 * 1024 * 1024);
for (let i = 0; i < content.length; i++) content[i] = (i * 31 + (i >> 11)) & 0xff;
const sha256 = createHash("sha256").update(content).digest("hex");
const upload = await json("POST", "/uploads", { size: content.length, sha256 });
const half = 1024 * 1024 + 7;
let r = await call("PUT", `/uploads/${upload.id}?offset=0`, content.subarray(0, half));
assert.equal(r.status, 200, r.body);
r = await call("PUT", `/uploads/${upload.id}?offset=0`, content.subarray(0, 10));
assert.equal(r.status, 409, "a part from the wrong offset is refused");
assert.ok(r.body.includes(`has ${half} bytes`), r.body);
assert.equal((await json("GET", `/uploads/${upload.id}`)).received, half);
r = await call("PUT", `/uploads/${upload.id}?offset=${half}`, content.subarray(half));
assert.equal(r.status, 200, r.body);
const doc = await json("POST", `/uploads/${upload.id}/finish`, { sha256, item_id: item.id, name: "trace.bin" });
assert.equal(doc.sha256, sha256);
assert.equal(doc.size, content.length);

// A range of it, then all of it.
const part = await fetch(`${base}/api/documents/${doc.id}/content`, { headers: { range: "bytes=2000000-2000099" } });
assert.equal(part.status, 206);
assert.deepEqual(new Uint8Array(await part.arrayBuffer()), content.subarray(2000000, 2000100));
const whole = new Uint8Array(await (await fetch(`${base}/api/documents/${doc.id}/content`)).arrayBuffer());
assert.equal(createHash("sha256").update(whole).digest("hex"), sha256);
assert.equal((await json("GET", `/documents/${doc.id}/verify`)).intact, true);

// The panel: what is stored, and a cleanup that is a dry run first.
const usage = await json("GET", "/storage");
assert.ok(usage.referenced.bytes >= content.length, JSON.stringify(usage));

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 1000 } });
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
await page.goto(`${base}/`);
const panel = page.getByRole("region", { name: "Storage" });
await panel.waitFor();
await panel.getByRole("button", { name: "Check what cleanup would remove" }).click();
await panel.getByRole("status").first().waitFor();
assert.match(await panel.innerText(), /Nothing to remove|Cleanup would remove/);
await panel.getByRole("button", { name: "Verify stored files" }).click();
await page.getByText(/stored files? still have their SHA-256/).waitFor();
await panel.screenshot({ path: `${shots}/storage-panel.png` });
assert.deepEqual(errors, []);
await browser.close();
console.log("storage: ok");
