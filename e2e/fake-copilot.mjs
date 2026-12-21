#!/usr/bin/env node
// A stand-in for `copilot --acp` in the end-to-end checks: it speaks the Agent Client Protocol on
// stdin/stdout like GitHub Copilot does, and on each prompt it starts the MCP server Tracegate
// handed it in session/new (the real `tracegate mcp --chat <conversation>`) and calls Tracegate
// through it: it reads the processes, then creates the one the prompt names ("... called <name>").
// It also says what Tracegate told it ahead of the person's words: that it was briefed, and what
// the person has on screen.
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";

const args = process.argv.slice(2);
if (!args.includes("--acp")) {
  console.error("fake copilot: expected --acp");
  process.exit(2);
}
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
const say = (sessionId, text) =>
  send({ method: "session/update", params: { sessionId, update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } } });

let mcpServer = null;

function startMcp() {
  const child = spawn(mcpServer.command, mcpServer.args, { stdio: ["pipe", "pipe", "inherit"] });
  const waiting = new Map();
  let next = 1;
  createInterface({ input: child.stdout }).on("line", (line) => {
    const m = JSON.parse(line);
    if (m.id !== undefined && waiting.has(m.id)) {
      waiting.get(m.id)(m);
      waiting.delete(m.id);
    }
  });
  const request = (method, params) =>
    new Promise((resolve) => {
      const id = next++;
      waiting.set(id, resolve);
      child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  return {
    async ready() {
      await request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "fake-copilot", version: "1" } });
      child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    },
    async call(name, input) {
      const answer = await request("tools/call", { name, arguments: input });
      const text = (answer.result?.content ?? []).map((c) => c.text ?? "").join("") || answer.error?.message || "";
      return { ok: !answer.error && !answer.result?.isError, text };
    },
    async tools() {
      const answer = await request("tools/list", {});
      return answer.result.tools.map((t) => t.name);
    },
    stop: () => child.kill(),
  };
}

createInterface({ input: process.stdin }).on("line", async (line) => {
  const m = JSON.parse(line);
  switch (m.method) {
    case "initialize":
      send({ id: m.id, result: { protocolVersion: 1, agentCapabilities: { mcpCapabilities: { http: false, sse: false } }, authMethods: [] } });
      break;
    case "session/new":
      mcpServer = m.params.mcpServers.find((s) => s.name === "tracegate");
      send({ id: m.id, result: { sessionId: "fake-1" } });
      break;
    case "session/prompt": {
      const sessionId = m.params.sessionId;
      const text = m.params.prompt.map((p) => p.text ?? "").join("");
      const name = /called (.+)$/.exec(text)?.[1]?.trim();
      if (text.startsWith("<tracegate_briefing>")) say(sessionId, "Briefed on Tracegate. ");
      const onScreen = /^On screen: (.+?)(?: \(|\.$)/m.exec(text)?.[1];
      if (onScreen) say(sessionId, `Looking at ${onScreen}. `);
      const mcp = startMcp();
      try {
        await mcp.ready();
        const tools = await mcp.tools();
        if (tools.includes("job_claim")) say(sessionId, "job_claim is offered. ");
        const list = await mcp.call("process_list", {});
        say(sessionId, list.ok ? "Read the processes. " : `Could not read: ${list.text}. `);
        if (name) {
          const made = await mcp.call("process_create", { name, description: "Made in the chat" });
          say(sessionId, made.ok ? `Created ${name}.` : `Not created: ${made.text}`);
        }
      } catch (e) {
        say(sessionId, `Failed: ${e}`);
      } finally {
        mcp.stop();
      }
      send({ id: m.id, result: { stopReason: "end_turn" } });
      break;
    }
    default:
      if (m.id !== undefined && m.method) send({ id: m.id, error: { code: -32601, message: `no ${m.method}` } });
  }
});
