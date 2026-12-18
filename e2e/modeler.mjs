// A stand-in for opening the exports in Camunda Modeler: every process and template the server
// holds is exported as BPMN 2.0 XML and imported into bpmn-js, the importer and renderer that
// bpmn.io and Camunda Modeler are built on, in a headless browser. The import must give no
// warning, and every BPMN element of the diagram must end up drawn. One screenshot per diagram.
//   TRACEGATE_URL=http://127.0.0.1:8791 node modeler.mjs
// Run it after the other checks, so that what they created is looked at too.
import { chromium } from "playwright-core";
import { createRequire } from "node:module";
import fs from "node:fs";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";
const require = createRequire(import.meta.url);
const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const out = `${process.env.E2E_DIR ?? "."}/shots/modeler/`;
fs.mkdirSync(out, { recursive: true });
const api = async (path) => (await fetch(`${base}/api${path}`)).json();

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 900 } });
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
await page.setContent('<!doctype html><html><body style="margin:0"><div id="canvas" style="width:1600px;height:900px"></div></body></html>');
for (const css of ["bpmn-js/dist/assets/diagram-js.css", "bpmn-js/dist/assets/bpmn-js.css", "bpmn-js/dist/assets/bpmn-font/css/bpmn-embedded.css"]) {
  await page.addStyleTag({ path: require.resolve(css) });
}
// The modeler's palette would cover the left edge of the screenshots.
await page.addStyleTag({ content: ".djs-palette { display: none }" });
await page.addScriptTag({ path: require.resolve("bpmn-js/dist/bpmn-modeler.development.js") });

const { processes } = await api("/processes?kind=all");
assert.ok(processes.length >= 5, "the server holds the seeded examples");
let elements = 0;
const failures = [];
for (const [n, listed] of processes.entries()) {
  const p = await api(`/processes/${listed.id}`);
  const xml = (await api(`/processes/${listed.id}/source?format=bpmn`)).source;
  const result = await page.evaluate(async (source) => {
    window.modeler?.destroy();
    window.modeler = new window.BpmnJS({ container: "#canvas" });
    try {
      const { warnings } = await window.modeler.importXML(source);
      window.modeler.get("canvas").zoom("fit-viewport");
      return { warnings: warnings.map((w) => w.message), drawn: window.modeler.get("elementRegistry").getAll().map((e) => e.id) };
    } catch (e) {
      return { error: String(e.message ?? e), warnings: (e.warnings ?? []).map((w) => w.message), drawn: [] };
    }
  }, xml);
  const label = `${p.kind} '${p.name}'`;
  if (result.error) failures.push(`${label}: bpmn-js could not open the export: ${result.error}`);
  for (const w of result.warnings) failures.push(`${label}: ${w}`);
  // Every BPMN element of the diagram is drawn (value-stream elements have no BPMN shape of their own).
  const drawn = new Set(result.drawn);
  const missing = p.graph.nodes.filter((node) => node.kind.startsWith("bpmn:") && !drawn.has(node.id)).map((node) => node.id);
  if (!result.error && missing.length > 0) failures.push(`${label}: not drawn by bpmn-js: ${missing.join(", ")}`);
  elements += result.drawn.length;
  const slug = p.name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 40);
  await page.waitForTimeout(150);
  await page.screenshot({ path: `${out}${String(n + 1).padStart(2, "0")}-${slug}.png` });
}
assert.deepEqual(failures, [], "bpmn-js opens every export without a warning");
assert.deepEqual(errors, [], "bpmn-js logs no errors");
console.log(`modeler: ok (${processes.length} diagrams, ${elements} elements drawn by bpmn-js, screenshots in ${out})`);
await browser.close();
