import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { socketName } from "../broker.ts";

type Handler = (event: any, ctx: any) => Promise<any> | any;

// Everything the extension put on pi.events, in order. Reset by each load().
let emitted: { channel: string; data: any }[] = [];

async function load(env: Record<string, string | undefined>) {
  emitted = [];
  const saved = { ...process.env };
  for (const key of Object.keys(process.env)) if (key.startsWith("BEARDR_") || key.startsWith("HERDR_")) delete process.env[key];
  Object.assign(process.env, env);
  const handlers = new Map<string, Handler>();
  try {
    const { default: extension } = await import(`../index.ts?${Math.random()}`);
    extension({
      on: (name: string, handler: Handler) => handlers.set(name, handler),
      events: { emit: (channel: string, data: any) => emitted.push({ channel, data }) },
    });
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

/** What the gateway does: read the content, then decide with the token that came with it. */
async function decideAfterReview(socket: string, requestId: string, decision: string) {
  const described = await ask(socket, { v: 2, op: "describe", request_id: requestId });
  assert.equal(described.ok, true);
  return ask(socket, { v: 2, op: "decide", request_id: requestId, review: described.request.review, decision });
}

const call = { toolName: "bash", toolCallId: "c1", input: { command: "ls" } };

test("a gated tool call is approved from the gateway socket and the local prompt closes", async () => {
  const directory = dir();
  const handlers = await load({
    HERDR_ENV: "1",
    HERDR_SOCKET_PATH: "/tmp/herdr.sock",
    HERDR_PANE_ID: "w1:p1",
    BEARDR_APPROVAL_DIR: directory,
    BEARDR_APPROVAL_TOOLS: "bash",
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
  const { pending } = await ask(socket, { v: 2, op: "pending" });
  assert.equal(pending.tool, "bash");
  const reply = await decideAfterReview(socket, pending.request_id, "approve");
  assert.deepEqual(reply, { ok: true, result: "applied" });
  assert.equal(await result, undefined, "approved calls run");
  assert.equal(promptClosed, true);
  await handlers.get("session_shutdown")!({}, ctx);
  assert.equal(fs.existsSync(socket), false);
});

test("denying from the gateway blocks the call with a reason", async () => {
  const directory = dir();
  const handlers = await load({ HERDR_ENV: "1", HERDR_SOCKET_PATH: "/s", HERDR_PANE_ID: "p", BEARDR_APPROVAL_DIR: directory, BEARDR_APPROVAL_TOOLS: "bash" });
  const ctx = { mode: "tui", ui: { confirm: (_t: string, _m: string, o: { signal: AbortSignal }) => new Promise<boolean>((r) => o.signal.addEventListener("abort", () => r(false))) } };
  await handlers.get("session_start")!({}, ctx);
  const socket = path.join(directory, socketName("/s", "p"));
  const result = handlers.get("tool_call")!(call, ctx);
  const { pending } = await ask(socket, { v: 2, op: "pending" });
  await decideAfterReview(socket, pending.request_id, "deny");
  assert.deepEqual(await result, { block: true, reason: "Denied from the beardr app" });
  await handlers.get("session_shutdown")!({}, ctx);
});

test("by default no tool is asked about and the extension stays idle", async () => {
  const handlers = await load({});
  assert.equal(handlers.size, 0);
  const handlers2 = await load({ BEARDR_APPROVAL_HEADLESS: "allow" });
  assert.equal(handlers2.size, 0);
});

test("local prompts work without herdr for tools named explicitly and others are not asked", async () => {
  const handlers = await load({ BEARDR_APPROVAL_TOOLS: "bash" });
  let asked = 0;
  const ctx = { mode: "tui", ui: { confirm: async () => (asked++, false) } };
  assert.deepEqual(await handlers.get("tool_call")!(call, ctx), { block: true, reason: "Denied by user" });
  assert.equal(await handlers.get("tool_call")!({ ...call, toolName: "read" }, ctx), undefined);
  assert.equal(asked, 1);
});

test("an interactive session does not prompt for bash when TOOLS is unset, even with HEADLESS=deny", async () => {
  for (const env of [{}, { BEARDR_APPROVAL_HEADLESS: "deny" }]) {
    const handlers = await load(env);
    const ctx = { mode: "tui", ui: { confirm: async () => assert.fail("must not prompt") } };
    assert.equal(await handlers.get("tool_call")?.(call, ctx), undefined);
  }
});

test("headless sessions run gated tools unless configured to deny", async () => {
  const ctx = { mode: "print", ui: {} };
  assert.equal(await (await load({ BEARDR_APPROVAL_TOOLS: "bash" })).get("tool_call")!(call, ctx), undefined);
  const strict = await load({ BEARDR_APPROVAL_TOOLS: "bash", BEARDR_APPROVAL_HEADLESS: "deny" });
  assert.equal((await strict.get("tool_call")!(call, ctx)).block, true);
});

test("HEADLESS=deny with TOOLS unset keeps blocking headless bash only", async () => {
  const handlers = await load({ BEARDR_APPROVAL_HEADLESS: "deny" });
  const ctx = { mode: "print", ui: {} };
  assert.deepEqual(await handlers.get("tool_call")!(call, ctx), { block: true, reason: "Blocked: approval needs an interactive session" });
  assert.equal(await handlers.get("tool_call")!({ ...call, toolName: "read" }, ctx), undefined);
});

test("an empty tool list disables the extension, including the headless block", async () => {
  assert.equal((await load({ BEARDR_APPROVAL_TOOLS: "" })).size, 0);
  assert.equal((await load({ BEARDR_APPROVAL_TOOLS: "", BEARDR_APPROVAL_HEADLESS: "deny" })).size, 0);
});

// herdr's pi integration counts these events: active:true adds a blocked prompt and
// active:false removes one, so they have to pair up exactly.
const blocked = () => emitted.filter((e) => e.channel === "herdr:blocked").map((e) => e.data);
const hung = () => ({
  mode: "tui",
  ui: {
    confirm: (_t: string, _m: string, o: { signal: AbortSignal }) =>
      new Promise<boolean>((resolve) => o.signal.addEventListener("abort", () => resolve(false))),
  },
});
const remoteEnv = (directory: string) => ({ HERDR_ENV: "1", HERDR_SOCKET_PATH: "/b", HERDR_PANE_ID: "p", BEARDR_APPROVAL_DIR: directory, BEARDR_APPROVAL_TOOLS: "bash" });
const tick = () => new Promise((resolve) => setTimeout(resolve, 10));

test("blocked is reported only while the dialog is open and cleared after a local answer", async () => {
  const handlers = await load({ BEARDR_APPROVAL_TOOLS: "bash" });
  let answer!: (approved: boolean) => void;
  let opened = false;
  const ctx = {
    mode: "tui",
    ui: {
      confirm: () => {
        assert.deepEqual(blocked(), [{ active: true, label: "Approval needed" }], "reported before the dialog opens");
        opened = true;
        return new Promise<boolean>((resolve) => (answer = resolve));
      },
    },
  };
  const result = handlers.get("tool_call")!(call, ctx);
  await tick();
  assert.equal(opened, true);
  assert.equal(blocked().length, 1);
  answer(true);
  assert.equal(await result, undefined);
  assert.deepEqual(blocked(), [{ active: true, label: "Approval needed" }, { active: false }]);
});

test("blocked is cleared when the gateway decides and when the run is cancelled", async () => {
  const directory = dir();
  const handlers = await load(remoteEnv(directory));
  const ctx = hung();
  await handlers.get("session_start")!({}, ctx);
  const socket = path.join(directory, socketName("/b", "p"));
  const result = handlers.get("tool_call")!(call, ctx);
  const { pending } = await ask(socket, { v: 2, op: "pending" });
  assert.equal(blocked().length, 1);
  await decideAfterReview(socket, pending.request_id, "approve");
  await result;
  assert.deepEqual(blocked().map((e) => e.active), [true, false]);

  const controller = new AbortController();
  const cancelled = handlers.get("tool_call")!(call, { ...ctx, signal: controller.signal });
  await tick();
  assert.equal(blocked().length, 3);
  controller.abort();
  assert.deepEqual(await cancelled, { block: true, reason: "Approval was cancelled" });
  await tick();
  assert.deepEqual(blocked().map((e) => e.active), [true, false, true, false]);
  await handlers.get("session_shutdown")!({}, ctx);
});

test("blocked is cleared when the dialog fails to open or rejects", async () => {
  const handlers = await load({ BEARDR_APPROVAL_TOOLS: "bash" });
  const throwing = { mode: "tui", ui: { confirm: () => { throw new Error("no ui"); } } };
  assert.deepEqual(await handlers.get("tool_call")!(call, throwing), { block: true, reason: "Denied by user" });
  const rejecting = { mode: "tui", ui: { confirm: () => Promise.reject(new Error("closed")) } };
  assert.deepEqual(await handlers.get("tool_call")!(call, rejecting), { block: true, reason: "Denied by user" });
  assert.deepEqual(blocked().map((e) => e.active), [true, false, true, false]);
});

test("a throwing event bus does not change the approval outcome", async () => {
  const saved = { ...process.env };
  const handlers = new Map<string, Handler>();
  try {
    for (const key of Object.keys(process.env)) if (key.startsWith("BEARDR_") || key.startsWith("HERDR_")) delete process.env[key];
    process.env.BEARDR_APPROVAL_TOOLS = "bash";
    const { default: extension } = await import(`../index.ts?${Math.random()}`);
    extension({
      on: (name: string, handler: Handler) => handlers.set(name, handler),
      events: { emit: () => { throw new Error("listener failed"); } },
    });
  } finally {
    Object.assign(process.env, saved);
  }
  assert.equal(await handlers.get("tool_call")!(call, { mode: "tui", ui: { confirm: async () => true } }), undefined);
});

test("concurrent requests are shown one at a time and every report is paired", async () => {
  const directory = dir();
  const handlers = await load(remoteEnv(directory));
  const ctx = hung();
  await handlers.get("session_start")!({}, ctx);
  const socket = path.join(directory, socketName("/b", "p"));
  const first = handlers.get("tool_call")!(call, ctx);
  const second = handlers.get("tool_call")!({ ...call, toolCallId: "c2" }, ctx);
  await tick();
  assert.equal(blocked().length, 1, "the queued request has not opened a dialog");
  const { pending } = await ask(socket, { v: 2, op: "pending" });
  await decideAfterReview(socket, pending.request_id, "approve");
  await first;
  await tick();
  const next = (await ask(socket, { v: 2, op: "pending" })).pending;
  assert.notEqual(next.request_id, pending.request_id);
  await decideAfterReview(socket, next.request_id, "deny");
  await second;
  await tick();
  let open = 0;
  for (const event of blocked()) {
    open += event.active ? 1 : -1;
    assert.ok(open >= 0 && open <= 2, "never negative");
  }
  assert.equal(open, 0);
  assert.equal(blocked().length, 4);
  await handlers.get("session_shutdown")!({}, ctx);
});

test("shutting down while the dialog is open clears blocked", async () => {
  const directory = dir();
  const handlers = await load(remoteEnv(directory));
  const ctx = hung();
  await handlers.get("session_start")!({}, ctx);
  const result = handlers.get("tool_call")!(call, ctx);
  await tick();
  assert.equal(blocked().length, 1);
  await handlers.get("session_shutdown")!({}, ctx);
  assert.deepEqual(await result, { block: true, reason: "Approval was cancelled" });
  await tick();
  assert.deepEqual(blocked().map((e) => e.active), [true, false]);
});

test("a call that is already cancelled never reports blocked", async () => {
  const handlers = await load({ BEARDR_APPROVAL_TOOLS: "bash" });
  const controller = new AbortController();
  controller.abort();
  const ctx = { mode: "tui", signal: controller.signal, ui: { confirm: async () => true } };
  assert.deepEqual(await handlers.get("tool_call")!(call, ctx), { block: true, reason: "Approval was cancelled" });
  assert.deepEqual(blocked(), []);
});

test("the remote copy is the exact command or the whole tool input and is never offered in pending", async () => {
  const directory = dir();
  const handlers = await load({ HERDR_ENV: "1", HERDR_SOCKET_PATH: "/s2", HERDR_PANE_ID: "p", BEARDR_APPROVAL_DIR: directory, BEARDR_APPROVAL_TOOLS: "*" });
  const shown: string[] = [];
  const ctx = {
    mode: "tui",
    ui: { confirm: (_t: string, message: string, o: { signal: AbortSignal }) => (shown.push(message), new Promise<boolean>((r) => o.signal.addEventListener("abort", () => r(false)))) },
  };
  await handlers.get("session_start")!({}, ctx);
  const socket = path.join(directory, socketName("/s2", "p"));
  const long = `echo ${"x".repeat(900)}`;
  const cases: [any, string | undefined][] = [
    [{ toolName: "bash", input: { command: long, timeout: 5 } }, long],
    [{ toolName: "write", input: { path: "/tmp/a", content: "hi" } }, '{"path":"/tmp/a","content":"hi"}'],
    [{ toolName: "bash", input: { command: "echo \ud800" } }, undefined],
    [{ toolName: "write", input: { content: "y".repeat(5000) } }, undefined],
  ];
  for (const [event, expected] of cases) {
    const result = handlers.get("tool_call")!({ toolCallId: "c", ...event }, ctx);
    const { pending } = await ask(socket, { v: 2, op: "pending" });
    assert.deepEqual(Object.keys(pending).sort(), ["expires_at_ms", "request_id", "tool"]);
    const described = await ask(socket, { v: 2, op: "describe", request_id: pending.request_id });
    if (expected === undefined) {
      assert.deepEqual(described, { ok: false, error: "unreviewable" });
      await ask(socket, { v: 2, op: "decide", request_id: pending.request_id, review: "0".repeat(32), decision: "approve" });
    } else {
      assert.equal(described.request.detail, expected);
      assert.equal((await decideAfterReview(socket, pending.request_id, "approve")).ok, true);
      assert.equal(await result, undefined);
      continue;
    }
    // Unreviewable requests stay open for the local prompt; abort it through shutdown below.
    assert.equal((await ask(socket, { v: 2, op: "pending" })).pending.request_id, pending.request_id);
    await handlers.get("session_shutdown")!({}, ctx);
    assert.deepEqual(await result, { block: true, reason: "Approval was cancelled" });
    await handlers.get("session_start")!({}, ctx);
  }
  // The local preview stays short; the exact content is only in the review reply.
  assert.ok(shown[0].length < long.length);
  await handlers.get("session_shutdown")!({}, ctx);
});
