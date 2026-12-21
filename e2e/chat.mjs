// The authoring chat in the browser, with a stand-in for the GitHub Copilot CLI:
//   node --import ./auth.mjs chat.mjs
// Expects the desktop at TRACEGATE_URL started with `--copilot fake-copilot.mjs` (run.sh). The
// stand-in reaches Tracegate the way Copilot does: through the `tracegate mcp --chat` it is given.
// Its reads run at once; its change waits for the person in the chat, runs once allowed, does not
// run when declined, and is recorded as the chat's. Internal operations are not offered.
// It is briefed once, and told what the person has on screen when that changes; the conversation
// shows only what the person typed.
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { signIn } from "./desktop.mjs";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const shots = `${process.env.E2E_DIR ?? "/tmp"}/shots`;
const api = async (path) => {
  const response = await fetch(`${base}/api${path}`);
  const body = await response.json();
  assert.ok(response.ok, `${path}: ${JSON.stringify(body)}`);
  return body;
};
const names = async () => (await api("/processes?kind=process")).processes.map((p) => p.name);

// The chat routes are behind the desktop's token like the rest.
const anonymous = await fetch(`${base}/api/chat/providers`, { headers: { "x-no-auth": "1" } });
assert.equal(anonymous.status, 401);
const { providers } = await api("/chat/providers");
assert.deepEqual(providers.map((p) => p.name).sort(), ["claude", "copilot"]);
assert.ok(providers.find((p) => p.name === "copilot").available, JSON.stringify(providers));

const browser = await chromium.launch({ channel: process.env.E2E_BROWSER_CHANNEL ?? "chrome", headless: true });
const context = await browser.newContext({ viewport: { width: 1600, height: 900 } });
await signIn(context);
const page = await context.newPage();
const errors = [];
page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
page.on("pageerror", (e) => errors.push(String(e)));

await page.goto(`${base}/processes`);
await page.getByRole("button", { name: "Chat" }).click();
const panel = page.getByRole("complementary", { name: "Chat" });
await panel.getByLabel("Chat with").selectOption("copilot");
await panel.getByRole("button", { name: "Start a conversation" }).click();

// The chat says what it is about: the chosen project and the page.
const projects = await api("/projects");
const project = projects.projects.find((p) => p.id === projects.default_project_id).name;
await panel.getByText(`About: ${project} › Processes`, { exact: true }).waitFor();

const suffix = Date.now().toString(36);
const allowed = `Chat made ${suffix}`;
const declined = `Chat declined ${suffix}`;

// Allowed: the change runs once the person says so.
await panel.getByLabel("Message").fill(`Make a process called ${allowed}`);
await panel.getByRole("button", { name: "Send" }).click();
const approval = panel.getByRole("group", { name: "Change: process_create" });
await approval.waitFor();
await panel.getByText("Read the processes.").waitFor();
// The agent was told about Tracegate and the page; the person's message shows as they typed it.
await panel.getByText('Briefed on Tracegate. Looking at the page "Processes".').waitFor();
assert.deepEqual(await panel.locator(".chat-msg.user").allTextContents(), [`Make a process called ${allowed}`]);
assert.ok(!(await names()).includes(allowed), "created before the person allowed it");
await page.screenshot({ path: `${shots}/chat-approval.png` });
await approval.getByRole("button", { name: "Allow" }).click();
await panel.getByText(`Created ${allowed}.`).waitFor();
assert.ok((await names()).includes(allowed));
// The page shows what the chat made.
await page.getByText(allowed).first().waitFor();
const made = (await api("/processes?kind=process")).processes.find((p) => p.name === allowed);
const audit = await api(`/audit?process_id=${made.id}`);
assert.equal(audit.entries.find((e) => e.op === "process_create").source, "chat");

// Declined: nothing is made, and the agent is told.
await panel.getByLabel("Message").fill(`Make a process called ${declined}`);
await panel.getByRole("button", { name: "Send" }).click();
const second = panel.getByRole("group", { name: "Change: process_create" }).last();
await second.getByRole("button", { name: "Decline" }).waitFor();
await second.getByRole("button", { name: "Decline" }).click();
await panel.getByText(/Not created: .*declined/).waitFor();
assert.ok(!(await names()).includes(declined), "a declined change was made");
assert.equal(await panel.getByText("job_claim is offered").count(), 0, "an internal operation was offered over MCP");
// Still on the same page, it was not told again what is on screen; briefed, once only.
assert.equal(await panel.getByText("Looking at").count(), 1);
assert.equal(await panel.getByText("Briefed on Tracegate.").count(), 1);

// On the page of a process, "this process" is that one.
await page.getByRole("link", { name: allowed }).first().click();
await panel.getByText(`About: ${project} › ${allowed}`, { exact: true }).waitFor();
await panel.getByLabel("Message").fill("What does this process do?");
await panel.getByRole("button", { name: "Send" }).click();
await panel.getByText(`Looking at the process "${allowed}".`).waitFor();
assert.equal(await panel.getByText("Briefed on Tracegate.").count(), 1);
assert.equal((await panel.locator(".chat-msg.user").allTextContents()).at(-1), "What does this process do?");

// The conversation survives a reload.
await page.reload();
await page.getByRole("complementary", { name: "Chat" }).getByText(`Created ${allowed}.`).waitFor();
await page.screenshot({ path: `${shots}/chat.png` });
assert.deepEqual(errors, []);
await browser.close();
console.log("chat: ok (Copilot's stand-in read freely through `tracegate mcp --chat`; its change waited for the person, ran when allowed and not when declined, recorded as the chat's; it was briefed once and told the page, then the process, the person had on screen)");
