// Runs every case through feelin and through Tracegate's FEEL (the feel_cli example) and lists
// where they differ. A difference must be in known.mjs, with who is right and the proof: the run
// fails (exit 1) on one that is not, and on an entry of known.mjs that no longer holds.
//   usage: node run.mjs /path/to/feel_cli [--all] [--known]
//   --all: every case with both answers.   --known: the listed differences with their proofs.
import { evaluate, unaryTest, isRange, isFunction } from "feelin";
import { spawnSync } from "node:child_process";
import { vars, expressions, unary } from "./cases.mjs";
import { known } from "./known.mjs";

const cli = process.argv[2];
const showAll = process.argv.includes("--all");
const showKnown = process.argv.includes("--known");
if (!cli) {
  console.error("usage: node run.mjs /path/to/feel_cli [--all] [--known]");
  process.exit(2);
}

function plain(v) {
  if (v === null || v === undefined) return null;
  if (isRange(v)) return String(v);
  if (isFunction(v)) return "function";
  if (typeof v === "function") return "function";
  if (Array.isArray(v)) return v.map(plain);
  if (typeof v === "object") {
    if (typeof v.toISO === "function" || v.iso !== undefined || v.constructor?.name?.startsWith("Feel")) return JSON.parse(JSON.stringify(v)) ?? String(v);
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, plain(x)]));
  }
  if (typeof v === "number" && !Number.isFinite(v)) return null;
  return v;
}

function feelin(c) {
  try {
    const r = c.kind === "unary" ? unaryTest(c.text, { ...vars, "?": c.input }) : evaluate(c.text, vars);
    return { ok: plain(r.value) };
  } catch (e) {
    return { error: String(e.message ?? e).split("\n")[0] };
  }
}

const cases = [
  ...expressions.map((text) => ({ kind: "expr", text, vars })),
  ...unary.map(([text, input]) => ({ kind: "unary", text, input, vars })),
];
const out = spawnSync(cli, { input: cases.map((c) => JSON.stringify(c)).join("\n") + "\n", encoding: "utf8", maxBuffer: 1 << 26 });
if (out.status !== 0) throw new Error(out.stderr);
const mine = out.stdout.trim().split("\n").map((l) => JSON.parse(l));

function same(a, b) {
  if (typeof a === "number" && typeof b === "number") return Math.abs(a - b) <= 1e-9 * Math.max(1, Math.abs(a), Math.abs(b));
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((x, i) => same(x, b[i]));
  if (a && b && typeof a === "object" && typeof b === "object") {
    const ka = Object.keys(a).sort(), kb = Object.keys(b).sort();
    return ka.length === kb.length && ka.every((k, i) => k === kb[i] && same(a[k], b[k]));
  }
  if (typeof a === "string" && typeof b === "string" && a.startsWith("function") && b.startsWith("function")) return true;
  return a === b;
}

let agree = 0;
const differ = [];
cases.forEach((c, i) => {
  const f = feelin(c), m = mine[i];
  // In a unary test, feelin answers null where nothing can be said; Tracegate's API answers false.
  const fv = c.kind === "unary" && f.ok === null ? false : f.ok;
  const ok = ("error" in f && "error" in m) || (!("error" in f) && !("error" in m) && same(fv, m.ok));
  if (ok) agree++;
  else differ.push({ c, f, m });
  if (showAll) console.log(`${ok ? "  " : "!!"} ${c.kind === "unary" ? `[${JSON.stringify(c.input)}] ` : ""}${c.text}\n      feelin: ${JSON.stringify(f)}\n      ours:   ${JSON.stringify(m)}`);
});
// Each difference against the list of known ones.
const label = (c) => `${c.kind === "unary" ? `[input ${JSON.stringify(c.input)}] ` : ""}${c.text}`;
const answer = (r) => ("error" in r ? { error: true } : r.ok);
const unlisted = [], changed = [], listed = [];
const met = new Set();
for (const d of differ) {
  const entry = known.find((k) => k.text === d.c.text && (d.c.kind !== "unary" || same(k.input, d.c.input)));
  if (!entry) {
    unlisted.push(d);
    continue;
  }
  met.add(entry);
  if (same(entry.feelin, answer(d.f)) && same(entry.tracegate, answer(d.m))) listed.push({ ...d, entry });
  else changed.push({ ...d, entry });
}
const stale = known.filter((k) => !met.has(k));

console.log(
  `${cases.length} cases (${expressions.length} expressions, ${unary.length} unary tests): ${agree} agree, ${differ.length} differ` +
    ` (${listed.length} known and settled, ${unlisted.length} not listed)`,
);
if (showKnown) {
  for (const { c, entry } of listed) {
    console.log(`- ${label(c)}\n    feelin: ${JSON.stringify(entry.feelin)}   Tracegate: ${JSON.stringify(entry.tracegate)}   right: ${entry.right}\n    ${entry.proof}`);
  }
}
for (const { c, f, m } of unlisted) {
  console.log(`- NOT LISTED: ${label(c)}\n    feelin: ${JSON.stringify(f)}\n    ours:   ${JSON.stringify(m)}`);
}
for (const { c, f, m, entry } of changed) {
  console.log(
    `- LISTED WITH OTHER ANSWERS: ${label(c)}\n    feelin: ${JSON.stringify(f)} (listed: ${JSON.stringify(entry.feelin)})\n    ours:   ${JSON.stringify(m)} (listed: ${JSON.stringify(entry.tracegate)})`,
  );
}
for (const k of stale) {
  console.log(`- LISTED BUT NO LONGER DIFFERENT (remove it from known.mjs): ${k.text}`);
}
if (unlisted.length || changed.length || stale.length) {
  console.log("\nSettle each line above: change Tracegate where the standard sides with feelin, or record the difference in known.mjs with its proof.");
  process.exit(1);
}
