// The publication service on this machine, started with the desktop (a desktop of its own here,
// on a workspace and ports of its own):
// - `--local-share` names one: the desktop starts it, waits until it answers, publishes to it, and
//   stops it when it stops;
// - a project whose sharing address is on this machine: the desktop starts that one when it starts;
// - one already running there is used as it is, and left running;
// - a port that something else holds: the named setting is refused, and says why.
//   node --import ./auth.mjs localshare.mjs
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import http from "node:http";
import path from "node:path";

const bin = process.env.E2E_BIN;
assert.ok(bin, "run.sh says which program the desktop is (E2E_BIN)");
const shareBin = path.join(path.dirname(bin), "tracegate-share");
const ui = (() => {
  const args = JSON.parse(process.env.E2E_DESKTOP_ARGS);
  return args[args.indexOf("--ui") + 1];
})();
const work = path.join(process.env.E2E_DIR ?? "/tmp", `localshare-${Date.now().toString(36)}`);
const data = path.join(work, "data");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const freePort = () =>
  new Promise((resolve) => {
    const s = net.createServer();
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });
const role = async (port) => {
  try {
    const r = await fetch(`http://127.0.0.1:${port}/api/health`, { signal: AbortSignal.timeout(800) });
    return (await r.json()).role;
  } catch {
    return null;
  }
};
const until = async (what, f, tries = 300) => {
  for (let i = 0; i < tries; i++) {
    const v = await f();
    if (v) return v;
    await sleep(100);
  }
  assert.fail(`waited too long for ${what}`);
};
const alive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

const sharePort = await freePort();
const desktopPort = await freePort();
const service = `http://127.0.0.1:${sharePort}`;
const shareData = path.join(data, `share-${sharePort}`);
let credential = null;
fs.mkdirSync(work, { recursive: true });

/** A desktop of its own; resolves once it answers. */
async function startDesktop(extra = []) {
  const log = path.join(work, `desktop-${Date.now()}.log`);
  const out = fs.openSync(log, "w");
  const child = spawn(bin, ["--data-dir", data, "--addr", `127.0.0.1:${desktopPort}`, "--ui", ui, "--workers", "0", "--no-open", ...extra], {
    stdio: ["ignore", out, out],
    env: { ...process.env, TRACEGATE_PUBLISHER_TOKEN: credential ?? "" },
  });
  const exited = new Promise((resolve) => child.on("exit", (code) => resolve(code)));
  const info = await until("the desktop", async () => {
    if (child.exitCode !== null) assert.fail(`the desktop stopped: ${fs.readFileSync(log, "utf8")}`);
    try {
      const o = JSON.parse(fs.readFileSync(path.join(data, "owner.json"), "utf8"));
      return o.pid === child.pid && (await fetch(`${o.url}/api/health`)).ok && o;
    } catch {
      return null;
    }
  });
  const api = async (method, p, body) => {
    const r = await fetch(`${info.url}/api${p}`, {
      method,
      headers: { "content-type": "application/json", authorization: `Bearer ${info.token}` },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await r.text();
    assert.ok(r.status < 300, `${method} ${p}: ${r.status} ${text}`);
    return text ? JSON.parse(text) : null;
  };
  const stop = async () => {
    child.kill("SIGTERM");
    return exited;
  };
  return { child, api, stop, log, exited };
}

// The workspace, made by a first start; then the service's data, where the desktop keeps it, with a
// publisher this desktop uses (from the environment, as the other checks do: no credential store
// is touched).
let desktop = await startDesktop();
assert.equal(await desktop.stop(), 0);
const added = execFileSync(shareBin, ["--data-dir", shareData, "publisher", "add", "this desktop"], { encoding: "utf8" });
credential = added.match(/^credential \(shown once\): (\S+)$/m)[1];

// 1. Named: started with the desktop, answers before the desktop does, serves the viewer.
desktop = await startDesktop(["--local-share", `127.0.0.1:${sharePort}`]);
assert.equal(await role(sharePort), "share", "the service answers once the desktop does");
assert.equal((await fetch(`${service}/view`)).status, 200, "with the viewer");
assert.match(await (await fetch(`${service}/view`)).text(), /rel="icon"/, "the viewer names its icon");
assert.equal((await fetch(`${service}/favicon.svg`)).headers.get("content-type"), "image/svg+xml", "and serves it");
const project = await desktop.api("POST", "/projects", { name: "Published here" });
await desktop.api("PUT", `/projects/${project.id}/sharing`, { service_url: service });
await desktop.api("POST", `/projects/${project.id}/sharing/publish`, {});
await until("revision 1", async () => (await desktop.api("GET", `/projects/${project.id}/sharing`)).last_published?.revision >= 1);
assert.equal(await desktop.stop(), 0, "the desktop stops cleanly");
await until("the service to stop with it", async () => (await role(sharePort)) === null, 100);

// 2. Not named: the project publishes to this machine, so the desktop starts that service again,
//    on the same data: the next revision follows the first.
desktop = await startDesktop();
assert.equal(await role(sharePort), "share");
await desktop.api("POST", `/projects/${project.id}/campaigns`, { name: "Second" });
await desktop.api("POST", `/projects/${project.id}/sharing/publish`, {});
await until("revision 2", async () => (await desktop.api("GET", `/projects/${project.id}/sharing`)).last_published?.revision >= 2);
// Killed outright: the service it started does not outlive it (Linux).
desktop.child.kill("SIGKILL");
await desktop.exited;
if (process.platform === "linux") await until("the service to stop with a killed desktop", async () => (await role(sharePort)) === null, 100);
fs.rmSync(path.join(data, "owner.json"), { force: true });

// 3. Already running there: used as it is, left running when the desktop stops.
const own = spawn(shareBin, ["--data-dir", shareData, "--addr", `127.0.0.1:${sharePort}`], { stdio: "ignore" });
await until("the service started by hand", async () => (await role(sharePort)) === "share");
desktop = await startDesktop();
assert.match(fs.readFileSync(desktop.log, "utf8"), /already runs: used as it is, left running/);
await desktop.api("POST", `/projects/${project.id}/campaigns`, { name: "Third" });
await desktop.api("POST", `/projects/${project.id}/sharing/publish`, {});
await until("revision 3", async () => (await desktop.api("GET", `/projects/${project.id}/sharing`)).last_published?.revision >= 3);
assert.equal(await desktop.stop(), 0);
await sleep(500);
assert.equal(await role(sharePort), "share", "the service started by hand still runs");
assert.ok(alive(own.pid));
own.kill("SIGTERM");
await until("the service started by hand to stop", async () => (await role(sharePort)) === null, 100);

// 4. Something else holds the port: the named setting is refused, and says why.
const other = http.createServer((_, res) => res.writeHead(404).end()).listen(sharePort, "127.0.0.1");
await new Promise((r) => other.once("listening", r));
const refused = spawn(bin, ["--data-dir", data, "--addr", `127.0.0.1:${desktopPort}`, "--workers", "0", "--no-open", "--local-share", `127.0.0.1:${sharePort}`], {
  stdio: ["ignore", "ignore", "pipe"],
});
let said = "";
refused.stderr.on("data", (d) => (said += d));
const code = await new Promise((resolve) => refused.on("exit", resolve));
other.close();
assert.notEqual(code, 0);
assert.match(said, new RegExp(`--local-share 127\\.0\\.0\\.1:${sharePort}: .*not .*publication service`));
console.log("localshare: started with the desktop and stopped with it, started again for a project publishing here, one running is reused, a port held by another is refused");
