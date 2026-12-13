import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { socketName } from "../broker.ts";

type Handler = (event: any, ctx: any) => Promise<any> | any;

async function load(env: Record<string, string | undefined>) {
  const saved = { ...process.env };
  for (const key of Object.keys(process.env)) if (key.startsWith("BEARDR_") || key.startsWith("HERDR_")) delete process.env[key];
  Object.assign(process.env, env);
  const handlers = new Map<string, Handler>();
  try {
    const { default: extension } = await import(`../index.ts?${Math.random()}`);
    extension({ on: (name: string, handler: Handler) => handlers.set(name, handler) });
  } finally {
    for (const key of Object.keys(process.env)) delete process.env[key];
    Object.assign(process.env, saved);
  }
  return handlers;
}

const created: string[] = [];
test.after(() => created.forEach((directory) => fs.rmSync(directory, { recursive: true, force: true })));

function dir() {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "beardr-ext-"));
  fs.chmodSync(directory, 0o700);
  created.push(directory);
  return directory;
}

function ask(socketPath: string, message: object): Promise<any> {
  return new Promise((resolve, reject) => {
    const socket = net.createConnection(socketPath);
    let data = "";
    socket.on("connect", () => socket.write(`${JSON.stringify(message)}\n`));
    socket.on("data", (chunk) => (data += chunk));
    socket.on("close", () => resolve(JSON.parse(data)));
    socket.on("error", reject);
  });
}

const call = { toolName: "bash", toolCallId: "c1", input: { command: "ls" } };

test("a gated tool call is approved from the gateway socket and the local prompt closes", async () => {
  const directory = dir();
  const handlers = await load({
    HERDR_ENV: "1",
    HERDR_SOCKET_PATH: "/tmp/herdr.sock",
    HERDR_PANE_ID: "w1:p1",
    BEARDR_APPROVAL_DIR: directory,
  });
  let promptClosed = false;
  const ctx = {
    mode: "tui",
    ui: {
      confirm: (_title: string, _message: string, options: { signal: AbortSignal }) =>
        new Promise<boolean>((resolve) =>
          options.signal.addEventListener("abort", () => {
            promptClosed = true;
            resolve(false);
          }),
        ),
    },
  };
  await handlers.get("session_start")!({}, ctx);
  const socket = path.join(directory, socketName("/tmp/herdr.sock", "w1:p1"));
  const result = handlers.get("tool_call")!(call, ctx);
  const { pending } = await ask(socket, { v: 1, op: "pending" });
  assert.equal(pending.tool, "bash");
  const reply = await ask(socket, { v: 1, op: "decide", request_id: pending.request_id, decision: "approve" });
  assert.deepEqual(reply, { ok: true, result: "applied" });
  assert.equal(await result, undefined, "approved calls run");
  assert.equal(promptClosed, true);
  await handlers.get("session_shutdown")!({}, ctx);
  assert.equal(fs.existsSync(socket), false);
});

test("denying from the gateway blocks the call with a reason", async () => {
  const directory = dir();
  const handlers = await load({ HERDR_ENV: "1", HERDR_SOCKET_PATH: "/s", HERDR_PANE_ID: "p", BEARDR_APPROVAL_DIR: directory });
  const ctx = { mode: "tui", ui: { confirm: (_t: string, _m: string, o: { signal: AbortSignal }) => new Promise<boolean>((r) => o.signal.addEventListener("abort", () => r(false))) } };
  await handlers.get("session_start")!({}, ctx);
  const socket = path.join(directory, socketName("/s", "p"));
  const result = handlers.get("tool_call")!(call, ctx);
  const { pending } = await ask(socket, { v: 1, op: "pending" });
  await ask(socket, { v: 1, op: "decide", request_id: pending.request_id, decision: "deny" });
  assert.deepEqual(await result, { block: true, reason: "Denied from the beardr app" });
  await handlers.get("session_shutdown")!({}, ctx);
});

test("local prompts work without herdr and ungated tools are not asked", async () => {
  const handlers = await load({});
  const ctx = { mode: "tui", ui: { confirm: async () => false } };
  assert.deepEqual(await handlers.get("tool_call")!(call, ctx), { block: true, reason: "Denied by user" });
  assert.equal(await handlers.get("tool_call")!({ ...call, toolName: "read" }, ctx), undefined);
});

test("headless sessions run gated tools unless configured to deny", async () => {
  const ctx = { mode: "print", ui: {} };
  assert.equal(await (await load({})).get("tool_call")!(call, ctx), undefined);
  const strict = await load({ BEARDR_APPROVAL_HEADLESS: "deny" });
  assert.equal((await strict.get("tool_call")!(call, ctx)).block, true);
});

test("an empty tool list disables the extension", async () => {
  assert.equal((await load({ BEARDR_APPROVAL_TOOLS: "" })).size, 0);
});
