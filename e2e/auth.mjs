// Preloaded into every check (node --import ./auth.mjs): calls to the desktop under test carry the
// access token of its current run, read from owner.json in its workspace at each call (a check may
// stop and start the desktop again, which gives it a new token). A call that sends its own
// `authorization` header, or `x-no-auth: 1`, is left as it is (the header is dropped).
import fs from "node:fs";
import path from "node:path";

const base = process.env.TRACEGATE_URL ?? "http://127.0.0.1:8791";
const dataDir = process.env.E2E_DATA_DIR;

export function token() {
  if (!dataDir) return null;
  try {
    return JSON.parse(fs.readFileSync(path.join(dataDir, "owner.json"), "utf8")).token;
  } catch {
    return null;
  }
}

const plain = globalThis.fetch;
globalThis.fetch = (input, init = {}) => {
  const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
  if (!url.startsWith(base)) return plain(input, init);
  const headers = new Headers(init.headers ?? (input instanceof Request ? input.headers : undefined));
  if (headers.get("x-no-auth")) headers.delete("x-no-auth");
  else if (!headers.has("authorization") && token()) headers.set("authorization", `Bearer ${token()}`);
  return plain(input, { ...init, headers });
};
