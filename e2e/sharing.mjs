// Sharing in the browser, against a real publication service (run.sh starts one, and hands its
// publisher credential to the desktop through TRACEGATE_PUBLISHER_TOKEN):
// - the Sharing page turns sharing on, publishes, makes a link;
// - the link opens the read-only viewer, which drops the secret from the address bar, says that
//   what it shows is a copy and of when, and shows the process, the item, its history and evidence;
// - a revision with a credential in it is blocked and does not reach the viewer; deciding the
//   finding is not a secret lets it through; a secret the desktop holds is found whatever it looks like;
// - revoking the link ends the open viewer's session; withdrawing warns that copies stay.
//   node --import ./auth.mjs sharing.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const service = process.env.E2E_SHARE_URL;
assert.ok(service, "run.sh starts the publication service and sets E2E_SHARE_URL");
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

const name = `Shared ${Date.now().toString(36)}`;
const project = await json("POST", "/projects", { name });
const proc = await json("POST", "/processes", {
  project_id: project.id,
  source: `name: Release review
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: review, kind: "bpmn:task", name: Review the release }
  - { id: sign, kind: "bpmn:task", name: Sign off }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: review }
  - { from: review, to: sign }
  - { from: sign, to: end }
`,
});
const item = await json("POST", "/items", { process_id: proc.id, name: "release 4.2" });
// A command that fails: its failed attempt is part of what is published.
const checks = await json("POST", "/processes", {
  project_id: project.id,
  source: `name: Nightly checks
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: run, kind: "bpmn:task", name: Run the checks, run: { command: "echo checking; exit 3", retries: 0 } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: run }
  - { from: run, to: end }
`,
});
const nightly = await json("POST", "/items", { process_id: checks.id, name: "nightly 17" });
for (let i = 0; i < 100; i++) {
  const { jobs } = await json("GET", `/jobs?item_id=${nightly.id}`);
  if (jobs.some((j) => j.status === "failed")) break;
  assert.ok(i < 99, `the failing command ran: ${JSON.stringify(jobs)}`);
  await new Promise((r) => setTimeout(r, 200));
}
const form = new FormData();
form.set("item_id", item.id);
form.set("node_id", "review");
form.set("file", new Blob(["check,result\nunit,pass\n"], { type: "text/csv" }), "checks.csv");
const upload = await fetch(`${base}/api/documents/upload`, { method: "POST", body: form });
assert.equal(upload.status, 200, await upload.clone().text());

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
await signIn(context);
const page = await context.newPage();
await page.goto(`${base}/sharing`);
await page.getByRole("heading", { name: `Sharing: ${name}` }).waitFor();
await page.getByText("This project is private").waitFor();

// Turned on: the credential comes from the environment here, so the field stays empty.
await page.getByLabel("Publication service").fill(service);
await page.getByRole("button", { name: "Turn sharing on" }).click();
await page.getByText("kept in the environment").waitFor();

await page.getByRole("button", { name: "Preview" }).click();
await page.getByText("Nothing blocks it.").waitFor();
await page.getByText("never published").waitFor();
await page.keyboard.press("Escape");
if (await page.getByRole("dialog").count()) await page.getByRole("dialog").getByRole("button").first().click();

await page.getByRole("button", { name: "Publish now" }).click();
const revisions = page.getByRole("table", { name: "Revisions" });
await revisions.getByRole("row").filter({ hasText: "Published" }).first().waitFor({ timeout: 20_000 });
assert.equal(await page.getByText("cannot be reached").count(), 0, "the links of a project the service knows");
await page.screenshot({ path: `${shots}/sharing-desktop.png`, fullPage: true });

// A link, shown once.
await page.getByLabel("Link label").fill("auditor");
await page.getByRole("button", { name: "Make a link" }).click();
const address = await page.getByLabel("Link address").inputValue();
assert.match(address, new RegExp(`^${service}/view#tgv_`));

// The viewer, in a browser that has nothing of the desktop.
const outsider = await browser.newContext({ viewport: { width: 1500, height: 1000 } });
const viewer = await outsider.newPage();
await viewer.goto(address);
await viewer.getByRole("heading", { name }).waitFor();
assert.ok(!viewer.url().includes("tgv_"), `the secret left the address bar: ${viewer.url()}`);
assert.ok(!viewer.url().includes("#"), viewer.url());
const note = viewer.getByRole("note");
await note.getByText(/A published copy, not live: revision 1, taken/).waitFor();
await viewer.getByRole("button", { name: /release 4\.2/ }).click();
await viewer.getByRole("heading", { name: /release 4\.2/ }).waitFor();
await viewer.getByRole("img", { name: "Process diagram" }).waitFor();
await viewer.getByLabel("Review the release (here now)").waitFor();
assert.equal(await viewer.getByLabel("Review the release (here now)").getAttribute("aria-description"), null, "a step with nothing holding it has no mark");
const history = viewer.getByRole("table", { name: "History" });
await history.getByRole("cell", { name: "Review the release" }).waitFor();
const evidence = viewer.getByRole("link", { name: "checks.csv" });
const [download] = await Promise.all([viewer.waitForEvent("download"), evidence.click()]);
const stream = await download.createReadStream();
let bytes = "";
for await (const chunk of stream) bytes += chunk;
assert.equal(bytes, "check,result\nunit,pass\n");
// Read-only: nothing on the page changes anything.
for (const label of ["Close", "Start", "Publish now", "Delete", "Resume"]) {
  assert.equal(await viewer.getByRole("button", { name: label, exact: true }).count(), 0, `the viewer has no ${label} button`);
}
await viewer.screenshot({ path: `${shots}/sharing-viewer.png`, fullPage: true });

// The failed attempt, and everything else of the revision.
await viewer.getByRole("button", { name: /nightly 17/ }).click();
// What holds a step is said on it, in words: the failed run, and nothing on a step without one.
assert.match((await viewer.locator('g[aria-label^="Run the checks"]').getAttribute("aria-description")) ?? "", /run failed/);
// Its runs, opened from the step: the failed attempt with its exit code.
await viewer.getByRole("link", { name: "Runs of Run the checks" }).click();
const attempts = viewer.getByRole("region", { name: "Runs of Run the checks" });
await attempts.getByRole("cell", { name: "failed" }).first().waitFor();
await attempts.getByRole("cell", { name: "3", exact: true }).first().waitFor();
await viewer.getByRole("button", { name: "Everything in this revision" }).click();
for (const section of ["project", "definitions", "states", "history", "reports", "evidence"]) {
  await viewer.getByRole("region", { name: `Section ${section}` }).waitFor();
}
await viewer.getByRole("button", { name: `item:${nightly.id}/attempts` }).click();
await viewer.getByLabel(`Record item:${nightly.id}/attempts`).getByText(/"exit_code": 3/).waitFor();
await viewer.getByRole("region", { name: "Section evidence" }).getByRole("link", { name: "checks.csv" }).waitFor();

// The item moves on and a credential lands in it: that revision is blocked and never reaches the viewer.
await json("POST", `/items/${item.id}/states/close`, { note: "staging password: Tr0ub4dor&3xyz" });
await page.getByRole("button", { name: "Publish now" }).click();
const blocked = page.getByRole("region", { name: "What blocks publication" });
await blocked.waitFor();
assert.ok(!(await blocked.innerText()).includes("Tr0ub4dor"), "the finding never shows the secret");
await viewer.reload();
await viewer.getByRole("note").getByText(/revision 1,/).waitFor();
assert.equal(await viewer.getByRole("combobox").locator("option").count(), 1, "the blocked revision is not published");

// Decided not to be a secret (with a reason), it goes through.
await blocked.getByLabel("Reason").fill("A sample value in the release notes, not a real password");
await blocked.getByRole("button", { name: "Not a secret" }).first().click();
await page.getByRole("button", { name: "Publish now" }).click();
await revisions.getByRole("row").filter({ hasText: "Published" }).nth(1).waitFor({ timeout: 20_000 });
await viewer.reload();
await viewer.getByRole("note").getByText(/revision 3,/).waitFor();
await viewer.getByRole("button", { name: /release 4\.2/ }).click();
await viewer.getByLabel("Sign off (here now)").waitFor();
await viewer.getByLabel("Review the release (passed)").waitFor();
// An older revision, with the item still open: it shows where the item was then.
await viewer.getByRole("combobox").selectOption("1");
await viewer.getByRole("note").getByText(/revision 1,/).waitFor();
await viewer.getByLabel("Review the release (here now)").waitFor();
await viewer.getByRole("combobox").selectOption("3");
await viewer.getByRole("note").getByText(/revision 3,/).waitFor();
await viewer.getByLabel("Sign off (here now)").waitFor();

// A secret this desktop holds (here an environment variable named like one, set by run.sh) is
// found whatever it looks like: no shape, no word announces it. Blocked, never shown; a person's
// "not a secret" lets it through.
const held = process.env.E2E_SAMPLE_SECRET;
assert.ok(held, "run.sh gives the desktop E2E_SAMPLE_SECRET");
await json("POST", "/notes", { item_id: item.id, body: `staging box: remember ${held} for the night run` });
await page.getByRole("button", { name: "Publish now" }).click();
const heldBlock = page.getByRole("region", { name: "What blocks publication" });
// Found in the note and in the item's history; the audit log has it redacted already.
await heldBlock.getByText("a secret this machine holds").first().waitFor();
const where = await heldBlock.getByRole("listitem").filter({ hasText: "a secret this machine holds" }).allInnerTexts();
assert.ok(where.some((w) => w.includes("/notes, field body")), where.join("\n"));
assert.ok(!where.some((w) => w.includes("/audit")), `the audit log keeps no secret this desktop holds: ${where.join("\n")}`);
assert.ok(!(await heldBlock.innerText()).includes(held), "the finding never shows the secret");
assert.ok(!(await heldBlock.innerText()).includes(held.slice(4)), "not even a part of it");
await heldBlock.getByLabel("Reason").fill("A sample phrase of the test, not a real credential");
// One decision covers the value wherever it is: the finding is the same.
await heldBlock.getByRole("listitem").filter({ hasText: "a secret this machine holds" }).first().getByRole("button", { name: "Not a secret" }).click();
await page.getByRole("button", { name: "Publish now" }).click();
await revisions.getByRole("row").filter({ hasText: "Published" }).nth(2).waitFor({ timeout: 20_000 });

// Revoked from the desktop: the open viewer loses its session at its next request.
await page.getByRole("button", { name: "Revoke" }).click();
await page.getByText("The service confirmed it.").waitFor();
await viewer.reload();
await viewer.getByRole("alert").getByText(/revoked|not valid|ended/).waitFor();
await viewer.goto(address);
await viewer.getByRole("alert").waitFor();

// Withdrawing warns that downloaded copies stay out there.
await page.getByRole("button", { name: "Withdraw published material" }).click();
await page.getByRole("dialog").getByText("cannot be recalled").waitFor();
await page.getByRole("dialog").getByRole("button", { name: "Withdraw", exact: true }).click();
await page.getByRole("dialog").getByText("The service confirmed it.").waitFor();
const status = await json("GET", `/projects/${project.id}/sharing`);
assert.ok(status.requests.some((r) => r.kind === "withdraw" && r.state === "done"), JSON.stringify(status.requests));
// The project itself is untouched.
assert.equal((await json("GET", `/items/${item.id}`)).tracking.current[0].node_name, "Sign off");

await browser.close();
console.log("sharing: publish, view, block, review, revoke and withdraw checked in the browser");
