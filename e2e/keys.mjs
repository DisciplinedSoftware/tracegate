// People's keys (passkeys, security keys), on a desktop of its own: turning touches on there
// upsets no other check. Chrome's virtual authenticators (DevTools protocol) stand in for Ann's
// and Bob's keys, one each: no real key is touched, nor the system's keyring. Only the key of
// whoever acts answers (the other is never touched): a person touches their own key.
// - the browser signs in at http://localhost:<port>, where passkeys work;
// - keys are added from the Bypass page: the first on the session, Bob's with Ann's touch;
//   recovery codes are shown once;
// - touches are asked for: over REST with the token alone, a bypass cannot be confirmed;
// - in the page, Ann confirms with her key, Bob approves with his: the bypass names who touched;
// - `tracegate verify` checks the proof's touches offline, and names Ann's first key;
// - Bob removes his key; Ann replaces a lost key with a recovery code;
// - with touches asked for everything, turning sharing on asks for one.
//   node keys.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";

const bin = process.env.E2E_BIN;
assert.ok(bin, "run.sh says which program the desktop is (E2E_BIN)");
const ui = (() => {
  const args = JSON.parse(process.env.E2E_DESKTOP_ARGS);
  return args[args.indexOf("--ui") + 1];
})();
const work = path.join(process.env.E2E_DIR ?? "/tmp", `keys-${Date.now().toString(36)}`);
const data = path.join(work, "data");
const shots = `${process.env.E2E_DIR ?? "/tmp"}/shots`;
fs.mkdirSync(shots, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (what, f, tries = 300) => {
  for (let i = 0; i < tries; i++) {
    const v = await f();
    if (v) return v;
    await sleep(100);
  }
  assert.fail(`waited too long for ${what}`);
};
const port = await new Promise((resolve) => {
  const s = net.createServer();
  s.listen(0, "127.0.0.1", () => {
    const { port } = s.address();
    s.close(() => resolve(port));
  });
});

fs.mkdirSync(work, { recursive: true });
const log = path.join(work, "desktop.log");
const desktop = spawn(bin, ["--data-dir", data, "--addr", `127.0.0.1:${port}`, "--ui", ui, "--workers", "0", "--no-open"], {
  stdio: ["ignore", fs.openSync(log, "w"), fs.openSync(log, "a")],
  // Nothing is published here; were it, the credential would come from here, never the keyring.
  env: { ...process.env, TRACEGATE_PUBLISHER_TOKEN: process.env.TRACEGATE_PUBLISHER_TOKEN || "e2e-keys-publishes-nothing" },
});
const owner = await until("the desktop", async () => {
  if (desktop.exitCode !== null) assert.fail(`the desktop stopped: ${fs.readFileSync(log, "utf8")}`);
  try {
    const o = JSON.parse(fs.readFileSync(path.join(data, "owner.json"), "utf8"));
    return o.pid === desktop.pid && (await fetch(`${o.url}/api/health`)).ok && o;
  } catch {
    return null;
  }
});
const api = `${owner.url}/api`;
const raw = (method, p, body) =>
  fetch(`${api}${p}`, {
    method,
    headers: { "content-type": "application/json", authorization: `Bearer ${owner.token}` },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
const json = async (method, p, body) => {
  const response = await raw(method, p, body);
  const text = await response.text();
  assert.ok(response.status < 300, `${method} ${p}: ${response.status} ${text}`);
  return text ? JSON.parse(text) : null;
};

let page = null;
try {
  // A run held back by a failed check, bypass allowed, another person approving.
  const project = await json("POST", "/projects", { name: "Keys" });
  const proc = await json("POST", "/processes", {
    project_id: project.id,
    source: `name: Release
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: check, kind: "bpmn:task", name: Check the build, data: { external: { type: keyed, result: { version: 1, outcomes: { pass: {}, fail: {} } } }, mandatory: { accept: [pass] } } }
  - { id: ship, kind: "bpmn:task", name: Ship, trigger: manual, data: { requires: [check] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: ship }
  - { from: ship, to: end }
`,
  });
  const item = await json("POST", "/items", { process_id: proc.id, name: "r1" });
  const { request } = await until("the check's request", async () => {
    const r = await json("POST", "/external-requests/claim", { owner: "e2e", types: ["keyed"] });
    return r.request ? r : null;
  });
  await json("POST", `/external-requests/${request.id}/submit`, {
    token: request.token,
    operation_id: request.operation_id,
    result: { tracegate_result: 1, operation_id: request.operation_id, definition_digest: request.definition_digest, outcome: "fail", data: {} },
  });
  await json("PUT", `/projects/${project.id}/bypass`, { bypass: "allowed", approval: "another_person", actor: "Ann" });
  await json("PUT", "/people", { name: "Ann", role: "owner", actor: "Ann" });
  await json("PUT", "/people", { name: "Bob", role: "approver", actor: "Ann" });

  const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1500, height: 1100 } });
  await context.addInitScript((id) => localStorage.setItem("tracegate.project", id), project.id);
  page = await context.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  // Signed in the way the desktop opens the browser: at localhost.
  const { ticket } = await json("POST", "/session/ticket");
  const site = `http://localhost:${port}`;
  await page.goto(`${site}/api/session/open?ticket=${ticket}`);
  assert.equal(new URL(page.url()).origin, site);

  // The keys: a virtual authenticator for each person, Bob's plugged in once Ann's key is made.
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const options = { protocol: "ctap2", transport: "usb", hasResidentKey: false, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true };
  const authenticator = { Ann: (await cdp.send("WebAuthn.addVirtualAuthenticator", { options })).authenticatorId };
  const held = async (person) => (await cdp.send("WebAuthn.getCredentials", { authenticatorId: authenticator[person] })).credentials;
  /** Only `person`'s key answers when the browser asks. */
  const touching = async (person) => {
    for (const [who, authenticatorId] of Object.entries(authenticator))
      await cdp.send("WebAuthn.setAutomaticPresenceSimulation", { authenticatorId, enabled: who === person });
  };

  await page.goto(`${site}/bypass`);
  await page.fill(".actor input", "Ann");
  const keys = page.getByRole("region", { name: "Keys of people" });
  const row = (name) => keys.getByRole("row").filter({ has: page.getByRole("rowheader", { name }) });
  // Ann's first key: the desktop's first, on its session.
  await keys.getByLabel("Key name").fill("Ann's YubiKey");
  await row("Ann").getByRole("button", { name: "Add a key" }).click();
  await row("Ann").getByText("added when no key was in use").waitFor();
  assert.equal((await held("Ann")).length, 1);
  // Bob's first key: made on his, let in by Ann's touch (an owner's).
  authenticator.Bob = (await cdp.send("WebAuthn.addVirtualAuthenticator", { options })).authenticatorId;
  // Bob's key makes it; then Ann touches hers, when the browser sends it.
  await touching("Bob");
  await page.route("**/api/people/keys", async (route) => {
    if (route.request().method() === "POST") await touching("Ann");
    await route.continue();
  });
  await keys.getByLabel("Key name").fill("Bob's key");
  await row("Bob").getByRole("button", { name: "Add a key" }).click();
  await row("Bob").getByText("added with a touch").waitFor();
  await page.unroute("**/api/people/keys");
  assert.equal((await held("Bob")).length, 1, "made on Bob's key");
  // Ann's recovery codes, with her touch: shown once.
  await row("Ann").getByRole("button", { name: "Make recovery codes" }).click();
  const dialog = page.getByRole("dialog", { name: "Recovery codes" });
  const codes = (await dialog.locator("pre").innerText()).trim().split("\n");
  assert.equal(codes.length, 10);
  assert.ok(codes.every((c) => /^[a-z2-7]{5}(-[a-z2-7]{1,5}){5}$/.test(c)), codes.join(" "));
  await page.screenshot({ path: `${shots}/keys-codes.png`, fullPage: true });
  await dialog.getByRole("button", { name: "I kept them" }).click();
  await row("Ann").getByText("10 recovery codes left").waitFor();
  // Before touches are asked for, Ann is told a second key would keep her from being locked out.
  await keys.getByText(/Before asking for touches: add a second key/).waitFor();
  assert.equal(await page.getByText("Give your name (at the top)").count(), 0, "the page follows the name typed at the top");
  // Touches asked for bypass: set with Ann's key.
  await keys.getByLabel("Touches asked for").selectOption("bypass");
  await until("the policy", async () => (await json("GET", "/people/keys")).policy === "bypass");
  await page.screenshot({ path: `${shots}/keys.png`, fullPage: true });

  // Asked for and confirmed by name in the page; over REST, the token alone cannot confirm.
  await page.goto(`${site}/items/${item.id}`);
  const panel = page.getByRole("region", { name: "Bypass" });
  await panel.getByRole("button", { name: "Bypass…" }).click();
  await panel.getByLabel(/Why should the run go on/).fill("the checker is down; checked by hand");
  await panel.getByRole("button", { name: "Ask for the bypass" }).click();
  await panel.getByText("asked for: to be confirmed").waitFor();
  const asked = (await json("GET", `/items/${item.id}`)).gates.bypasses[0];
  const forged = await raw("POST", `/bypasses/${asked.id}/confirm`, { typed: "Check the build", actor: "Ann" });
  assert.equal(forged.status, 403);
  const answer = await forged.json();
  assert.equal(answer.error.code, "step_up_required", JSON.stringify(answer));
  assert.match(answer.error.step_up.statement, /^tracegate step-up v1\nop: bypass_confirm\n/);
  // Ann confirms, with her key.
  await panel.getByLabel("Step name").fill("Check the build");
  await panel.getByRole("button", { name: "I understand, confirm the bypass" }).click();
  await panel.getByText("Waiting for another person with the owner or approver role").waitFor();
  // Bob, at the same desktop, approves with his key.
  await touching("Bob");
  await page.fill(".actor input", "Bob");
  await page.reload();
  await panel.getByRole("button", { name: "Approve the bypass" }).click();
  await page.getByRole("region", { name: "Mandatory checks" }).getByText("bypassed, not accepted").waitFor();
  const decided = (await json("GET", `/items/${item.id}`)).gates.bypasses[0];
  assert.deepEqual([decided.state, decided.confirmed_by, decided.decided_by, decided.key_policy], ["approved", "Ann", "Bob", "bypass"]);
  assert.ok(decided.confirmed_touch && decided.decided_touch, JSON.stringify(decided));
  // The item page says both were made with a key.
  const history = panel.locator(".bypass-history");
  await history.getByText(/by Bob\s*\(with a key\)/).waitFor();
  await history.getByText(/confirmed by Ann \(with a key\)/).waitFor();
  await page.screenshot({ path: `${shots}/keys-bypassed.png`, fullPage: true });

  // The run's proof carries both touches, and `tracegate verify` checks them offline, back to
  // Ann's first key, whose fingerprint it prints to compare with the one she keeps.
  const proofPath = path.join(work, "proof.json");
  fs.writeFileSync(proofPath, JSON.stringify(await json("GET", `/items/${item.id}/proof`)));
  const annFirst = (await json("GET", "/people/keys")).keys.find((k) => k.person === "Ann");
  let verified = spawnSync(bin, ["verify", proofPath], { encoding: "utf8" });
  assert.equal(verified.status, 0, verified.stdout + verified.stderr);
  assert.match(verified.stdout, /note: 2 touches of people's keys checked/);
  assert.ok(verified.stdout.includes(`Ann: ${annFirst.fingerprint} (added on the desktop's session`), verified.stdout);
  // The approval said to be Ann's: verify says the key that signed is Bob's.
  const edited = JSON.parse(fs.readFileSync(proofPath, "utf8"));
  edited.bypasses[0].decided_by = "Ann";
  fs.writeFileSync(proofPath, JSON.stringify(edited));
  verified = spawnSync(bin, ["verify", proofPath], { encoding: "utf8" });
  assert.equal(verified.status, 1, verified.stdout);
  assert.match(verified.stdout, /not ok: bypass .*: approved by Ann, but the key that signed is Bob's/);

  // Bob removes his key, with his touch (DELETE, the touch in its body).
  await page.goto(`${site}/bypass`);
  await row("Bob").getByRole("button", { name: "Remove" }).click();
  await row("Bob").getByText(/removed .* by Bob/).waitFor();

  // Ann lost her key: one of her recovery codes, and a new key (on another authenticator).
  authenticator.Ann2 = (await cdp.send("WebAuthn.addVirtualAuthenticator", { options })).authenticatorId;
  await touching("Ann2");
  await page.fill(".actor input", "Ann");
  await keys.getByText("Lost every key?").click();
  await keys.getByLabel("Whose key was lost").fill("Ann");
  await keys.getByLabel("Recovery code").fill(codes[0]);
  await keys.getByRole("button", { name: "Add a new key" }).click();
  await row("Ann").getByText("added with a recovery code").waitFor();
  await row("Ann").getByText("9 recovery codes left").waitFor();
  assert.equal((await held("Ann2")).length, 1, "made on her new key");

  // Touches asked for every change a person makes, set with her new key; then sharing, turned on
  // from its page, asks for a touch too.
  await keys.getByLabel("Touches asked for").selectOption("all");
  await until("the policy", async () => (await json("GET", "/people/keys")).policy === "all");
  if (process.env.E2E_SHARE_URL) {
    const withToken = await raw("PUT", `/projects/${project.id}/sharing`, { service_url: process.env.E2E_SHARE_URL, actor: "Ann" });
    assert.equal(withToken.status, 403, "the token alone does not turn sharing on");
    await page.goto(`${site}/sharing`);
    await page.getByLabel("Publication service").fill(process.env.E2E_SHARE_URL);
    await page.getByRole("button", { name: "Turn sharing on" }).click();
    await page.getByText("kept in the environment").waitFor();
    assert.equal((await json("GET", `/projects/${project.id}/sharing`)).service_url, process.env.E2E_SHARE_URL);
  } else {
    console.log("keys: sharing under touches for everything: SKIPPED, run.sh starts the publication service (E2E_SHARE_URL)");
  }

  // The run's proof, exported again now that keys have changed (Bob's removed, Ann's replaced):
  // its touches were made with keys in use then, and it still holds.
  fs.writeFileSync(proofPath, JSON.stringify(await json("GET", `/items/${item.id}/proof`)));
  verified = spawnSync(bin, ["verify", proofPath], { encoding: "utf8" });
  assert.equal(verified.status, 0, verified.stdout + verified.stderr);
  assert.ok(verified.stdout.includes(`Ann: ${annFirst.fingerprint} (added on the desktop's session`), verified.stdout);

  assert.deepEqual(errors, []);
  await browser.close();
  console.log(
    "keys: added through the browser at localhost, Bob's with Ann's touch; codes once; with touches asked for, Ann confirms and Bob approves with their keys, the token alone cannot; verify checks the proof's touches offline; a key removed; a lost key replaced with a recovery code" +
      (process.env.E2E_SHARE_URL ? "; sharing asks for a touch" : ""),
  );
} catch (e) {
  // What the page said, for whoever reads the failure.
  if (page) {
    console.error("keys: the page shows:", await page.locator(".error-box").allInnerTexts().catch(() => []));
    await page.screenshot({ path: `${shots}/keys-failed.png`, fullPage: true }).catch(() => {});
  }
  throw e;
} finally {
  desktop.kill();
}
