// The desktop under test, for checks that stop it the hard way and start it again, and for the
// browser, which signs in the way a person does: through the one-time link the desktop opens.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { token } from "./auth.mjs";

export const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dataDir = process.env.E2E_DATA_DIR;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export function owner() {
  return JSON.parse(fs.readFileSync(path.join(dataDir, "owner.json"), "utf8"));
}

/** Kills the desktop at once, as a crash or a power cut would: it cleans nothing up. */
export async function crash() {
  const { pid } = owner();
  process.kill(pid, "SIGKILL");
  for (let i = 0; i < 100; i++) {
    try {
      process.kill(pid, 0);
    } catch {
      return pid;
    }
    await sleep(50);
  }
  assert.fail("the desktop did not die");
}

/** Starts the desktop again on the same workspace and address, detached: it outlives this check. */
export async function startAgain(previousPid) {
  const args = JSON.parse(process.env.E2E_DESKTOP_ARGS);
  const log = fs.openSync(path.join(process.env.E2E_DIR, `desktop-${Date.now()}.log`), "w");
  const child = spawn(process.env.E2E_BIN, args, { stdio: ["ignore", log, log], detached: true });
  child.unref();
  for (let i = 0; i < 300; i++) {
    try {
      const info = owner();
      if (info.pid !== previousPid && (await fetch(`${base}/api/health`)).ok) {
        assert.equal(info.url, base, "the desktop is back at the same address");
        return info;
      }
    } catch {
      /* not up yet */
    }
    await sleep(100);
  }
  assert.fail("the desktop did not start again");
}

/** Signs a browser context in, as opening Tracegate from its launcher does. The editor's panel
 * shows every setting of a step, as someone who opened "More settings" once has it, unless
 * `allSettings` is false (the panel as it is the first time). */
export async function signIn(context, { allSettings = true } = {}) {
  if (allSettings) await context.addInitScript(() => localStorage.setItem("tracegate.moreSettings", "open"));
  const response = await fetch(`${base}/api/session/ticket`, { method: "POST" });
  assert.equal(response.status, 200);
  const { ticket } = await response.json();
  const page = await context.newPage();
  await page.goto(`${base}/api/session/open?ticket=${ticket}`);
  await page.close();
  assert.ok((await context.cookies(base)).some((c) => c.name === "tracegate_token"), "the browser is signed in");
}

export { token };
