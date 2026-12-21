// A run followed step by step through the running desktop: Run on a process of the guided
// example starts a run and opens it; a step tells what to do and cannot be closed before what it
// asks for is handed in; a gate shows what an earlier step handed in and asks for its own. A run
// that waits for a person shows no pause or stop; one that waits at a timer is paused, resumed
// and stopped for good, from its page, its row of the Runs tab and its process's card. Run asks
// for the variables a process reads, and the editor shows what a step asks for.
//   node --import ./auth.mjs guided.mjs
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const work = process.env.E2E_DIR ?? "/tmp";
const shots = `${work}/shots`;
mkdirSync(shots, { recursive: true });
const call = async (method, path, body) => {
  const response = await fetch(`${base}/api${path}`, {
    method,
    headers: { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  return { status: response.status, body: text ? JSON.parse(text) : null };
};
const ok = async (method, path, body) => {
  const r = await call(method, path, body);
  assert.ok(r.status < 300, `${method} ${path}: ${r.status} ${JSON.stringify(r.body)}`);
  return r.body;
};

const template = (await ok("GET", "/templates")).templates.find((t) => t.name === "Guided port (example)");
assert.ok(template, "the guided example is seeded");
const proc = await ok("POST", `/templates/${template.id}/processes`, { name: `Guided port ${Date.now().toString(36)}` });
assert.deepEqual(proc.warnings ?? [], []);

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 1000 } });
await signIn(context, { allSettings: false });
const page = await context.newPage();
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));

// Run: one press starts a run (the process reads no variables) and opens it step by step.
await page.goto(`${base}/processes/${proc.id}`);
await page.getByRole("button", { name: "Run", exact: true }).click();
await page.waitForURL(/\/runs\//);
const itemId = page.url().split("/runs/")[1];
const item = () => ok("GET", `/items/${itemId}`);
assert.equal((await item()).name, "Run 1");
assert.equal((await item()).status, "in_progress");

// The first step says what to do and asks for the file map: no Done before it is there.
const step = (name) => page.getByRole("article", { name: `Step ${name}` });
let card = step("Take the inventory");
await card.getByText(/List every source file of the original code/).waitFor();
await card.getByText("The list of source files with their target modules").waitFor();
const done = card.getByRole("button", { name: "Done" });
assert.equal(await done.isDisabled(), true, "Done waits for the file map");
await card.getByText("Hand in file_map first.").waitFor();
// The engine refuses too, whoever asks.
const visit = (await item()).tracking.actions[0].visit_id;
const early = await call("POST", `/items/${itemId}/states/close`, { visit_id: visit, outcomes: [] });
assert.equal(early.status, 409, JSON.stringify(early.body));
assert.match(early.body.error.message, /asks for 'file_map'/);

writeFileSync(`${work}/file-map.md`, "solver.f90 -> solver.rs\nmesh.f90 -> mesh.rs\n");
await card.getByLabel("File for file_map").setInputFiles(`${work}/file-map.md`);
await card.getByRole("link", { name: "file-map.md" }).waitFor();
await page.screenshot({ path: `${shots}/guided-step.png` });
await done.click();

// The gate shows what the step before handed in, and asks for what its decision rests on.
card = step("All files mapped?");
await card.getByText("From earlier steps").waitFor();
await card.locator(".step-uses").getByRole("link", { name: "file-map.md" }).waitFor();
await card.locator(".step-uses").getByText("from Take the inventory").waitFor();
const yes = card.getByRole("button", { name: "yes", exact: true });
assert.equal(await yes.isDisabled(), true, "the decision waits for the review");
await card.getByRole("button", { name: "or give a link" }).click();
await card.getByLabel("Link for mapping_review").fill("https://example.com/reviews/17");
await card.getByRole("button", { name: "Hand in", exact: true }).click();
await card.getByRole("link", { name: /example\.com\/reviews\/17/ }).waitFor();
await yes.and(page.locator(":enabled")).waitFor();

// A run that waits for a person has nothing to pause or stop: the step has its own buttons.
assert.equal(await page.getByRole("button", { name: /^(Pause|Stop) Run 1$/ }).count(), 0, "no pause or stop on a manual step");
assert.equal((await item()).tracking.automated, false);
// Paused all the same (over the API): the run says so, nothing of it can be closed (in the page
// or over REST), and the page offers to resume it.
await ok("POST", `/items/${itemId}/pause`, { actor: "e2e" });
await page.getByRole("status").getByText(/Nothing starts and no step can be closed until it is resumed/).waitFor();
assert.equal(await yes.isDisabled(), true, "a paused run's gate cannot be decided");
const gate = (await item()).tracking.actions[0];
const whilePaused = await call("POST", `/items/${itemId}/states/close`, { visit_id: gate.visit_id, outcomes: [gate.outcomes.find((o) => o.name === "yes").edge_id] });
assert.equal(whilePaused.status, 409, JSON.stringify(whilePaused.body));
assert.match(whilePaused.body.error.message, /is paused/);
await page.screenshot({ path: `${shots}/guided-paused.png` });
await page.getByRole("button", { name: "Resume Run 1" }).click();
await page.getByRole("status").waitFor({ state: "detached" });
await yes.click();

// An optional artifact does not hold the step.
card = step("Record the reference outputs");
await card.getByText("optional").waitFor();
writeFileSync(`${work}/golden.txt`, "42.0\n");
await card.getByLabel("File for golden_outputs").setInputFiles(`${work}/golden.txt`);
await card.getByRole("link", { name: "golden.txt" }).waitFor();
await card.getByRole("button", { name: "Done" }).click();

// What was handed in is the run's, and is kept as the evidence of its step.
card = step("Port the code");
await card.locator(".step-uses").getByRole("link", { name: "file-map.md" }).waitFor();
const artifacts = page.getByRole("region", { name: "Artifacts of this run" });
for (const name of ["file_map", "mapping_review", "golden_outputs"]) await artifacts.getByText(name, { exact: true }).waitFor();
let view = await item();
assert.deepEqual(view.variables.inventory.evidence.map((e) => [e.role, e.name]), [["file_map", "file-map.md"]]);
assert.equal(view.variables.files_mapped.evidence[0].role, "mapping_review");

// Where the runs are listed, a run that waits for a person has no controls either.
await page.goto(`${base}/processes/${proc.id}`);
await page.getByRole("tab", { name: /^Runs \(/ }).click();
const manual = page.getByRole("row", { name: /Run 1/ });
await manual.getByRole("link", { name: "Step by step" }).waitFor();
assert.equal(await manual.getByRole("button").count(), 0, "no controls on a run that waits for a person");

// A run with something that goes by itself (here a timer): pause, resume and stop are its controls.
const timed = await ok("POST", "/processes", {
  source: `name: Wait then review ${Date.now().toString(36)}
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: wait, kind: "bpmn:intermediateEvent", name: Wait for the night, data: { event_type: timer, duration: 1h } }
  - { id: review, kind: "bpmn:task", name: Review }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: wait }
  - { from: wait, to: review }
  - { from: review, to: end }
`,
});
await page.goto(`${base}/processes/${timed.id}`);
await page.getByRole("button", { name: "Run", exact: true }).click();
await page.waitForURL(/\/runs\//);
const timedId = page.url().split("/runs/")[1];
await step("Wait for the night").getByText(/Waits for its timer/).waitFor();
assert.equal((await ok("GET", `/items/${timedId}`)).tracking.automated, true);
await page.getByRole("button", { name: "Pause Run 1" }).click();
await page.getByRole("status").getByText(/Nothing starts and no step can be closed until it is resumed/).waitFor();
assert.ok((await ok("GET", `/items/${timedId}`)).paused, "the run is paused");
await page.getByRole("button", { name: "Resume Run 1" }).click();
await page.getByRole("status").waitFor({ state: "detached" });
// Stop, for good: the page asks first, the run ends as stopped and says so on both of its pages.
page.once("dialog", (d) => d.accept());
await page.getByRole("button", { name: "Stop Run 1" }).click();
await page.getByRole("heading", { name: "Stopped" }).waitFor();
view = await ok("GET", `/items/${timedId}`);
assert.equal(view.status, "completed");
assert.equal(view.outcome, "stopped");
await page.getByRole("button", { name: "Stop Run 1" }).waitFor({ state: "detached" });
await page.screenshot({ path: `${shots}/guided-stopped.png` });
await page.getByRole("link", { name: "Details" }).click();
await page.waitForURL(/\/items\//);
await page.getByRole("heading", { name: "Stopped" }).waitFor();

// The Runs tab: such a run is paused and resumed from its row, and opens step by step from there.
const second = await ok("POST", "/items", { process_id: timed.id, name: "Second run" });
await page.goto(`${base}/processes/${timed.id}`);
await page.getByRole("tab", { name: /^Runs \(/ }).click();
const row = page.getByRole("row", { name: /Second run/ });
await row.getByRole("button", { name: "Pause Second run" }).click();
await row.getByText("Paused").waitFor();
await row.screenshot({ path: `${shots}/guided-items-row.png` });
assert.ok((await ok("GET", `/items/${second.id}`)).paused);
await row.getByRole("button", { name: "Resume Second run" }).click();
await row.getByText("Paused").waitFor({ state: "detached" });
await row.getByRole("link", { name: "Step by step" }).click();
await page.waitForURL(new RegExp(`/runs/${second.id}`));
await step("Wait for the night").waitFor();

// The list of processes: a process's runs under way are there with their controls, and Run.
await page.goto(`${base}/processes`);
const tile = page.locator(".card", { hasText: timed.name });
await tile.getByRole("button", { name: "Run", exact: true }).waitFor();
const under = tile.getByRole("list", { name: "Runs under way" });
await under.getByRole("link", { name: "Second run" }).waitFor();
assert.equal(await under.getByRole("link", { name: "Run 1" }).count(), 0, "a stopped run is not under way");
await under.getByRole("button", { name: "Pause Second run" }).click();
await under.getByText("Paused").waitFor();
await tile.screenshot({ path: `${shots}/guided-card.png` });
await under.getByRole("button", { name: "Resume Second run" }).click();
await under.getByText("Paused").waitFor({ state: "detached" });
assert.ok(!(await ok("GET", `/items/${second.id}`)).paused, "resumed");
// The manual run is listed on its process's card, without controls.
const plain = page.locator(".card", { hasText: proc.name }).getByRole("list", { name: "Runs under way" });
await plain.getByRole("link", { name: "Run 1" }).waitFor();
assert.equal(await plain.getByRole("button").count(), 0);

// A process whose command reads a variable: Run asks for it first, the command's step is shown
// under way, and the person's step after it shows what the command's result left as evidence.
const mixed = await ok("POST", "/processes", {
  source: `name: Built then reviewed ${Date.now().toString(36)}
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: build
    kind: "bpmn:task"
    name: Build
    run:
      command: |
        sleep 1
        echo "built $TARGET" > "$TG_ARTIFACTS/build.log"
        printf '{"tracegate_result":1,"operation_id":"%s","attempt_id":"%s","outcome":"built","evidence":[{"role":"build_log","artifact":"build.log"}]}' "$TG_OPERATION_ID" "$TG_ATTEMPT_ID" > "$TG_OUTPUT"
      env: { TARGET: "\${target}" }
      result: { version: 1, outcomes: { built: { exit_codes: [0], evidence: [build_log] } } }
  - id: review
    kind: "bpmn:task"
    name: Review the build
    description: Read the build log and say whether it is good.
    data: { uses: [build_log] }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: build }
  - { from: build, to: review }
  - { from: review, to: end }
`,
});
assert.deepEqual(mixed.warnings ?? [], []);
await page.goto(`${base}/processes/${mixed.id}`);
await page.getByRole("button", { name: "Run", exact: true }).click();
const dialog = page.getByRole("dialog");
assert.equal(await dialog.getByLabel("Run name").inputValue(), "Run 1");
await dialog.getByLabel("Run name").fill("Nightly");
await dialog.getByLabel("Variable target").fill("x86");
await dialog.getByRole("button", { name: "Start" }).click();
await page.waitForURL(/\/runs\//);
const built = page.url().split("/runs/")[1];
assert.equal((await ok("GET", `/items/${built}`)).variables.target, "x86");
await step("Build").getByText(/Waits for a worker|A command is running/).waitFor();
card = step("Review the build");
await card.locator(".step-uses").getByRole("link", { name: "build.log" }).waitFor({ timeout: 60_000 });
await card.locator(".step-uses").getByText("from Build").waitFor();
await card.getByRole("button", { name: "Done" }).click();
await page.getByRole("heading", { name: "Finished" }).waitFor();
await page.getByRole("button", { name: "Run it again" }).waitFor();

// The editor: clicking a step opens its panel, which leads with what to do and what is asked of
// the person; the settings few steps need are folded away.
await page.goto(`${base}/processes/${proc.id}`);
await page.locator(".tg-node", { hasText: "Take the inventory" }).first().click();
const panel = page.locator(".props");
assert.match(await panel.locator(".field", { hasText: "What to do" }).locator("textarea").inputValue(), /List every source file/);
assert.equal(await panel.locator(".more-settings").getAttribute("open"), null, "the other settings are folded away");
assert.equal(await panel.locator(".field", { hasText: "Kind" }).isVisible(), false);
const fields = panel.locator(".ask-fields");
await fields.scrollIntoViewIfNeeded();
assert.equal(await fields.getByLabel("Ask 1 name").inputValue(), "file_map");
assert.equal(await fields.getByLabel("Ask 1 kind").inputValue(), "artifact");
// One more artifact, a box to tick and a short answer.
await fields.getByRole("button", { name: "a file or a link" }).click();
await fields.getByLabel("Ask 2 name").fill("Dependency Graph");
assert.equal(await fields.getByLabel("Ask 2 name").inputValue(), "dependency_graph", "a name is brought to an artifact name");
await fields.getByLabel("Ask 2 description").fill("The dependencies between the files");
await fields.getByRole("button", { name: "a box to tick" }).click();
await fields.getByLabel("Ask 3 description").fill("Every file is in the list");
await fields.getByRole("button", { name: "a short answer" }).click();
await fields.getByLabel("Ask 4 description").fill("How many files?");
// Words that give no name still make an ask.
await fields.getByRole("button", { name: "a box to tick" }).click();
await fields.getByLabel("Ask 5 description").fill("100 %?");
await fields.locator(".ask-edit").nth(4).getByLabel("required").uncheck();
await fields.screenshot({ path: `${shots}/guided-editor.png` });
const asked = async () => (await ok("GET", `/processes/${proc.id}`)).graph.nodes.find((n) => n.id === "inventory").data.asks;
for (let i = 0; i < 100 && (await asked()).length < 5; i++) await new Promise((r) => setTimeout(r, 100));
assert.deepEqual(await asked(), [
  { name: "file_map", description: "The list of source files with their target modules" },
  { name: "dependency_graph", description: "The dependencies between the files" },
  { name: "every_file_is_in_the_list", type: "confirm", description: "Every file is in the list" },
  { name: "how_many_files", type: "text", description: "How many files?" },
  { name: "confirm_5", type: "confirm", description: "100 %?", required: false },
]);
// A later step can be shown the artifact, not the tick or the answer.
await page.locator(".tg-node", { hasText: "Port the code" }).first().click();
await page.locator(".props .ask-uses").getByText("dependency_graph").waitFor();
assert.equal(await page.locator(".props .ask-uses").getByText("every_file_is_in_the_list").count(), 0);
// The folded settings open, and stay open.
await page.locator(".props .more-settings > summary").click();
await page.locator(".props .field", { hasText: "Kind" }).waitFor();
// What is set in there shows on the fold, so that a step that starts by hand does not look like one that does not.
assert.equal(await page.locator(".props .more-set").count(), 0);
await page.locator(".props .field", { hasText: "Starts" }).locator("select").selectOption("manual");
assert.equal((await page.locator(".props .more-set").innerText()).trim(), "1 set");
await page.locator(".props .field", { hasText: "Starts" }).locator("select").selectOption("automatic");
await page.locator(".props .more-set").waitFor({ state: "detached" });
await page.locator(".tg-node", { hasText: "All files mapped?" }).first().click();
await page.locator(".props .field", { hasText: "Kind" }).waitFor();
await page.locator(".props").getByText(/A person decides here: each outgoing flow is a button/).waitFor();

// A new run of the edited process: the step asks for the tick and the answer with its artifacts,
// in the panel beside the diagram, and cannot be closed before.
const third = await ok("POST", "/items", { process_id: proc.id, name: "Third run" });
await page.goto(`${base}/runs/${third.id}`);
await page.locator(".canvas-wrap .tg-node", { hasText: "Take the inventory" }).first().waitFor();
card = step("Take the inventory");
await card.getByLabel("File for file_map").setInputFiles(`${work}/file-map.md`);
await card.getByLabel("File for dependency_graph").setInputFiles(`${work}/golden.txt`);
await card.getByRole("link", { name: "golden.txt" }).waitFor();
const finish = card.getByRole("button", { name: "Done" });
assert.equal(await finish.isDisabled(), true, "the box is not ticked");
await card.getByText("Tick what is asked first.").waitFor();
await card.getByLabel("Every file is in the list").check();
await card.getByText(/Answer first: How many files\?/).waitFor();
await card.getByLabel("How many files?").fill("2");
await page.screenshot({ path: `${shots}/guided-run.png` });
await finish.click();
await step("All files mapped?").waitFor();
assert.deepEqual((await ok("GET", `/items/${third.id}`)).variables.inventory.answers, { every_file_is_in_the_list: true, how_many_files: "2" });
// A step clicked on the diagram shows in the panel: one that is done, with what was handed in there.
await page.locator(".canvas-wrap .tg-node", { hasText: "Take the inventory" }).first().click();
const info = page.getByRole("complementary", { name: "The step" });
await info.getByText(/Done in this run/).waitFor();
await info.locator(".step-uses").getByRole("link", { name: "file-map.md" }).waitFor();
await info.getByRole("button", { name: /Back to what is to do now/ }).click();
await step("All files mapped?").waitFor();

// A hand-in checked by a script: the step waits, takes a file, and its command decides.
const checkedTemplate = (await ok("GET", "/templates")).templates.find((t) => t.name === "Checked report (example)");
assert.ok(checkedTemplate, "the checked example is seeded");
const checkedProc = await ok("POST", `/templates/${checkedTemplate.id}/processes`, { name: `Checked report ${Date.now().toString(36)}` });
assert.deepEqual(checkedProc.warnings ?? [], []);
// The editor says so in the step's panel, and asks for files only.
await page.goto(`${base}/processes/${checkedProc.id}`);
await page.locator(".tg-node", { hasText: "Hand in the report" }).first().click();
const performed = page.locator(".props .field", { hasText: "Performed by" }).locator("select");
assert.equal(await performed.inputValue(), "checked");
assert.match(await page.locator(".props .field", { hasText: "What to do" }).locator("textarea").inputValue(), /Hand in the report/);
await page.locator(".props .ask-fields").getByText("Before the command runs, the person").waitFor();
assert.deepEqual(await page.locator(".props .ask-fields").getByLabel("Ask 1 kind").locator("option").allInnerTexts(), ["hands in a file"]);
assert.equal(await page.locator(".props .ask-fields").getByRole("button", { name: "a box to tick" }).count(), 0);
assert.equal(await page.locator(".props .ask-fields").getByRole("button", { name: "Remove ask 1" }).count(), 0, "it asks for one file at least");
await page.screenshot({ path: `${shots}/checked-editor.png` });
// The gate after it says where a script's decision comes from.
await page.locator(".tg-node", { hasText: "Publish it?" }).first().click();
await page.locator(".props").getByText(/A gate runs no script itself/).waitFor();

// The choice made by hand, on a new process: a task done by a person becomes one whose command
// checks a file, and back to a command that starts by itself, which asks nothing.
const drawn = await ok("POST", "/processes", {
  source: `name: Drawn by hand ${Date.now().toString(36)}
nodes:
  - { id: start, kind: "bpmn:startEvent", name: Start }
  - { id: review, kind: "bpmn:task", name: Review the file, data: { asks: [{ name: notes }, { name: seen, type: confirm, description: "Seen" }] } }
  - { id: end, kind: "bpmn:endEvent", name: End }
edges:
  - { from: start, to: review }
  - { from: review, to: end }
`,
});
const reviewNode = async () => (await ok("GET", `/processes/${drawn.id}`)).graph.nodes.find((n) => n.id === "review");
const until = async (what, test) => {
  for (let i = 0; i < 100; i++) {
    if (test(await reviewNode())) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  assert.fail(`${what}: ${JSON.stringify(await reviewNode())}`);
};
await page.goto(`${base}/processes/${drawn.id}`);
await page.locator(".tg-node", { hasText: "Review the file" }).first().click();
assert.equal(await performed.inputValue(), "person");
await performed.selectOption("checked");
// The files come along, the tick does not: a command reads files. The step now waits to be started.
// (A command not written yet is not saved: until it is, the step is a person's that waits to be started.)
await until("made a checked hand-in", (n) => n.trigger === "manual" && JSON.stringify(n.data.asks) === JSON.stringify([{ name: "notes" }]));
await page.locator(".props .ask-fields").getByText("Before the command runs, the person").waitFor();
await page.locator(".props .field", { hasText: "Command" }).locator("textarea").fill('test -s "$TG_GIVEN_NOTES"');
await until("its command is saved", (n) => n.run?.command === 'test -s "$TG_GIVEN_NOTES"');
assert.deepEqual((await ok("GET", `/processes/${drawn.id}`)).warnings ?? [], []);
await performed.selectOption("worker");
await until("back to a command that starts by itself", (n) => n.trigger === undefined && n.run?.command && n.data?.asks === undefined);
assert.equal(await page.locator(".props .ask-fields h4").count(), 0, "a command that starts by itself asks nothing");
await performed.selectOption("checked");
await until("checked again, asking for a file", (n) => n.trigger === "manual" && n.data?.asks?.length === 1 && n.data.asks[0].name === "file");
await page.locator(".props .field", { hasText: "Command" }).locator("textarea").fill('test -s "$TG_GIVEN_FILE"');
await until("its command reads the file", (n) => n.run?.command === 'test -s "$TG_GIVEN_FILE"');

// Its command fails for an empty file: the step stays, says so, and takes another file to check again.
const drawnRun = await ok("POST", "/items", { process_id: drawn.id, name: "Drawn run" });
await page.goto(`${base}/runs/${drawnRun.id}`);
card = step("Review the file");
writeFileSync(`${work}/empty.txt`, "");
await card.getByLabel("File for file").setInputFiles(`${work}/empty.txt`);
await card.getByRole("link", { name: "empty.txt" }).waitFor();
await card.getByRole("button", { name: "Check", exact: true }).click();
const again = card.getByRole("button", { name: "Check again" });
await again.waitFor({ timeout: 20_000 });
await card.getByText("Not accepted").waitFor();
// A failed command waits for a person: the run has nothing to pause or stop.
await page.getByRole("button", { name: "Pause" }).waitFor({ state: "detached" });
assert.equal(await page.getByRole("button", { name: "Stop" }).count(), 0);
await card.getByText(/The command ended with exit code 1/).waitFor();
// Taken back, there is nothing to check again.
await card.getByRole("button", { name: "Remove empty.txt" }).click();
await card.getByText("Hand in file first.").waitFor();
assert.equal(await again.isDisabled(), true);
await page.screenshot({ path: `${shots}/checked-failed.png` });
writeFileSync(`${work}/full.txt`, "something\n");
await card.getByLabel("File for file").setInputFiles(`${work}/full.txt`);
await card.getByRole("link", { name: "full.txt" }).waitFor();
await again.click();
await page.getByRole("heading", { name: "Finished" }).waitFor({ timeout: 20_000 });
assert.equal((await ok("GET", `/items/${drawnRun.id}`)).variables.review.handed[0].name, "full.txt");

await page.goto(`${base}/processes/${checkedProc.id}`);

await page.getByRole("button", { name: "Run", exact: true }).click();
await page.waitForURL(/\/runs\//);
const checkedId = page.url().split("/runs/")[1];
card = step("Hand in the report");
const check = card.getByRole("button", { name: "Check", exact: true });
assert.equal(await check.isDisabled(), true, "nothing is handed in yet");
await card.getByText("Hand in report first.").waitFor();
assert.equal(await card.getByRole("button", { name: "or give a link" }).count(), 0, "a command reads a file, not an address");
// Nothing goes by itself while it waits for the file: no pause or stop.
assert.equal(await page.getByRole("button", { name: "Pause" }).count(), 0);
// A report without its Results: the command refuses it, and the step is back, saying why.
writeFileSync(`${work}/report.md`, "# Summary\nIt went well.\n");
await card.getByLabel("File for report").setInputFiles(`${work}/report.md`);
await card.getByRole("link", { name: "report.md" }).waitFor();
await check.click();
await card.getByText(/did not accept what was handed in last time: the report lacks a section: Results/).waitFor({ timeout: 20_000 });
assert.equal(await check.isDisabled(), true, "the new stay asks anew");
await page.screenshot({ path: `${shots}/checked-refused.png` });
// A complete one: the command accepts it, and a person reads it and confirms.
writeFileSync(`${work}/report.md`, "# Summary\nIt went well.\n\n# Results\n42\n");
await card.getByLabel("File for report").setInputFiles(`${work}/report.md`);
await card.getByRole("link", { name: "report.md" }).waitFor();
await check.click();
card = step("Publish it?");
await card.waitFor({ timeout: 20_000 });
await card.locator(".step-uses").getByRole("link", { name: "report.md" }).waitFor();
await card.getByLabel("I read the report").check();
await card.getByRole("button", { name: "yes" }).click();
await page.getByRole("heading", { name: "Finished" }).waitFor();
const checkedRun = await ok("GET", `/items/${checkedId}`);
assert.equal(checkedRun.variables.check.ok, true);
assert.equal(checkedRun.variables.check.message, "both sections are there");
assert.equal(checkedRun.variables.check.handed.length, 1, "the command was given the one file of its stay");
assert.equal(checkedRun.variables.check.handed[0].name, "report.md");

assert.deepEqual(errors, []);
await browser.close();
console.log("guided: ok");
