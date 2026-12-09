// Opens what Tracegate exports in Camunda Modeler itself: every process and template of the
// server as BPMN 2.0 XML, and every stored DMN file. The Modeler runs without a window
// (Electron's headless platform), with a throwaway profile, and with its error reports, usage
// statistics and update checks switched off, both in its settings and by `--disable-remote-interactions`,
// and with the component updates of the browser it is built on off as well: it reaches no server,
// which is checked. A file passes when the Modeler shows its diagram
// and writes nothing about it to its log; what its linter remarks is listed, and does not fail.
//
// A file with a flow that leads nowhere is opened too: the Modeler must complain about that one,
// which shows that a complaint would be seen.
//
//   CAMUNDA_MODELER=/path/to/camunda-modeler TRACEGATE_URL=http://127.0.0.1:8791 node camunda-modeler.mjs
import { _electron as electron } from "playwright-core";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import assert from "node:assert/strict";

const bin = process.env.CAMUNDA_MODELER;
assert.ok(bin && fs.existsSync(bin), "CAMUNDA_MODELER names the camunda-modeler program");
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dir = process.env.E2E_DIR ?? fs.mkdtempSync(path.join(os.tmpdir(), "tracegate-camunda-"));
const work = path.resolve(dir, "camunda-modeler");
const shots = path.resolve(dir, "shots/camunda-modeler");
fs.rmSync(work, { recursive: true, force: true });
fs.mkdirSync(`${work}/files`, { recursive: true });
fs.mkdirSync(shots, { recursive: true });
const api = async (p) => (await fetch(`${base}/api${p}`)).json();
const slug = (name) => name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 40);

// ---- what to open
const files = [];
const { processes } = await api("/processes?kind=all");
assert.ok(processes.length >= 5, "the server holds the seeded examples");
for (const [n, listed] of processes.entries()) {
  const xml = (await api(`/processes/${listed.id}/source?format=bpmn`)).source;
  const file = `${work}/files/${String(n + 1).padStart(2, "0")}-${slug(listed.name)}.bpmn`;
  fs.writeFileSync(file, xml);
  files.push({ file, label: `${listed.kind} '${listed.name}'`, kind: "bpmn" });
}
const { decisions = [] } = await api("/decisions");
for (const [n, listed] of decisions.entries()) {
  const stored = await api(`/decisions/${listed.id}`);
  if (typeof stored.source !== "string") continue;
  const file = `${work}/files/dmn-${String(n + 1).padStart(2, "0")}-${slug(listed.name)}.dmn`;
  fs.writeFileSync(file, stored.source);
  files.push({ file, label: `DMN file '${listed.name}'`, kind: "dmn" });
}
// The control: a flow of one of the exports leads to an element that is not there.
const first = files.map((f) => fs.readFileSync(f.file, "utf8")).find((xml) => /<bpmn:sequenceFlow [^>]*targetRef="/.test(xml));
assert.ok(first, "one of the exports has a flow");
const target = /targetRef="([^"]+)"/.exec(/<bpmn:sequenceFlow [^>]*>/.exec(first)[0]);
const control = `${work}/files/zz-control-flow-to-nowhere.bpmn`;
fs.writeFileSync(control, first.replace(target[0], 'targetRef="nowhere"'));
files.push({ file: control, label: "the control", kind: "bpmn", control: true });

// ---- open them, a dozen tabs at a time
const env = { ...process.env };
delete env.DISPLAY;
delete env.WAYLAND_DISPLAY; // no window on anybody's desktop
let version = "";
const lint = [];
async function openBatch(batch, n) {
  // What the Modeler would ask on its first start is answered beforehand: it may send nothing.
  const profile = `${work}/profile-${n}`;
  fs.mkdirSync(profile, { recursive: true });
  const nothing = { ENABLE_CRASH_REPORTS: false, ENABLE_USAGE_STATISTICS: false, ENABLE_UPDATE_CHECKS: false };
  fs.writeFileSync(`${profile}/config.json`, JSON.stringify({ "editor.privacyPreferences": nothing }));
  const app = await electron.launch({
    executablePath: bin,
    // The files come first: the Modeler reads what follows one of its own flags as that flag's value.
    // Nothing leaves the machine: the Modeler's own remote calls are off, and so are those of the
    // browser it is built on (component updates), with a proxy that leads nowhere for whatever is left.
    args: [
      ...batch.map((f) => f.file),
      "--no-sandbox",
      "--ozone-platform=headless",
      "--disable-gpu",
      `--user-data-dir=${profile}`,
      "--disable-component-update",
      "--disable-background-networking",
      "--proxy-server=http://127.0.0.1:9",
      "--disable-remote-interactions=true",
    ],
    env,
    timeout: 90000,
  });
  try {
    const page = await app.firstWindow();
    await page.waitForSelector(".tab", { timeout: 60000 });
    await page.waitForTimeout(1500);
    assert.equal(await page.getByText("Privacy Preferences").count(), 0, "the Modeler took the settings it was given and does not ask");
    for (const f of batch) {
      const name = path.basename(f.file);
      await page.locator(`.tab[title="${f.file}"]`).click();
      // A BPMN diagram shows shapes; a DMN file without a drawing of its own shows its first table.
      const drawn = ".djs-shape, .dmn-decision-table-container td, .tjs-container td";
      try {
        await page.waitForFunction((sel) => [...document.querySelectorAll(sel)].some((e) => e.getClientRects().length > 0), drawn, { timeout: 20000 });
      } catch {
        // Nothing drawn: said below.
      }
      await page.waitForTimeout(700);
      const seen = await page.evaluate((sel) => {
        const visible = (e) => e.getClientRects().length > 0;
        const count = (selector) => Number(document.querySelector(selector)?.textContent?.trim() || 0);
        return {
          shapes: [...document.querySelectorAll(sel)].filter(visible).length,
          errors: count(".errors"),
          warnings: count(".warnings"),
          version: [...document.querySelectorAll("footer *, [class*=status] *")].map((e) => e.textContent.trim()).find((t) => /^\d+\.\d+\.\d+/.test(t)) ?? "",
        };
      }, drawn);
      Object.assign(f, seen);
      version ||= seen.version;
      if (seen.errors + seen.warnings > 0) {
        // What the linter says is in the Problems list of the panel at the bottom.
        await page.locator(".errors").first().click().catch(() => {});
        await page.waitForTimeout(400);
        const problems = await page.evaluate(() =>
          [...document.querySelectorAll(".panel__body [class*=problem], .panel__body li, .panel__body .entry")]
            .filter((e) => e.getClientRects().length > 0)
            .map((e) => e.textContent.replace(/\s+/g, " ").trim())
            .filter(Boolean),
        );
        lint.push(`${f.label}: ${seen.errors} error(s), ${seen.warnings} warning(s)${problems.length ? ": " + [...new Set(problems)].slice(0, 8).join(" | ") : ""}`);
      }
      if (!f.control) await page.screenshot({ path: `${shots}/${name.replace(/\.(bpmn|dmn)$/, "")}.png` });
    }
    // The log of the Modeler: what it had to say about any file of this batch, by the file's path.
    await page.getByText("Output", { exact: true }).first().click({ timeout: 3000 }).catch(() => {});
    await page.waitForTimeout(400);
    const said = await page.evaluate(() => [...document.querySelectorAll(".panel__body .entry")].map((e) => e.textContent.replace(/\s+/g, " ").trim()));
    for (const f of batch) f.log = said.filter((line) => line.includes(f.file));
    const unplaced = said.filter((line) => !batch.some((f) => line.includes(f.file)));
    assert.deepEqual(unplaced, [], "every line of the Modeler's log names one of the files");
  } finally {
    await app.close().catch(() => {});
  }
  // What the browser inside the Modeler remembers of the servers it talked to: none.
  const net = `${profile}/Network Persistent State`;
  const servers = fs.existsSync(net) ? (JSON.parse(fs.readFileSync(net, "utf8")).net?.http_server_properties?.servers ?? []) : [];
  assert.deepEqual(servers.map((x) => x.server), [], "the Modeler reached no server");
  const settings = JSON.parse(fs.readFileSync(`${profile}/config.json`, "utf8"))["editor.privacyPreferences"];
  assert.deepEqual(settings, nothing, "its reports, statistics and update checks are still off");
}
const size = 12;
for (let i = 0; i < files.length; i += size) await openBatch(files.slice(i, i + size), i / size);

// ---- what came of it
const failures = [];
for (const f of files.filter((f) => !f.control)) {
  if (!(f.shapes > 0)) failures.push(`${f.label}: Camunda Modeler drew nothing`);
  for (const line of f.log ?? []) failures.push(`${f.label}: ${line.replace(`[${f.file}] `, "")}`);
}
const controlFile = files.find((f) => f.control);
assert.ok(
  (controlFile.log ?? []).some((line) => /unresolved reference/.test(line)),
  `the Modeler complains about the control, so a complaint would be seen: ${JSON.stringify(controlFile.log)}`,
);
assert.deepEqual(failures, [], "Camunda Modeler opens every export without a complaint");
const opened = files.filter((f) => !f.control);
const shapes = opened.reduce((sum, f) => sum + f.shapes, 0);
console.log(
  `camunda modeler ${version}: ok (${opened.filter((f) => f.kind === "bpmn").length} BPMN diagrams and ${opened.filter((f) => f.kind === "dmn").length} DMN file(s) opened, ${shapes} shapes and table cells drawn, nothing in its log; the control was complained about; it reached no server)`,
);
console.log(`  screenshots: ${shots}`);
if (lint.length > 0) {
  console.log(`  its linter (rules for Camunda's own engines) remarks on ${lint.length} file(s):`);
  for (const line of lint) console.log(`  - ${line}`);
}
