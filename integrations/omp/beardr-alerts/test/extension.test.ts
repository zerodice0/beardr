import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import { type AlertInput } from "../alert.ts";
import { type AlertHandle, register } from "../index.ts";

type Handler = (event: Record<string, unknown>, ctx: FakeContext) => unknown;

interface Row {
  provider: string;
  credential: { type: string; email?: string };
}

interface Tombstone {
  id: number;
  provider: string;
  type: string;
  cause: string;
  email?: string;
}

interface FakeModel {
  provider: string;
  id: string;
}

interface FakeContext {
  agent: { kind: string };
  modelRegistry: {
    authStorage: unknown;
    find(provider: string, id: string): FakeModel | undefined;
    getAll(kind: string): FakeModel[];
  };
}

/** A credential store another session can change; `fire()` is OMP's generation notification. */
class FakeStore {
  active: Row[];
  disabled: Tombstone[];
  reads = 0;
  polls = 0;
  listeners: ((generation: number) => void)[] = [];

  constructor(active: Row[], disabled: Tombstone[]) {
    this.active = active;
    this.disabled = disabled;
  }

  credentials = {
    list: () => {
      this.reads++;
      return this.active;
    },
    listDisabled: async () => this.disabled,
    onGeneration: (listener: (generation: number) => void) => {
      this.listeners.push(listener);
      return () => {
        this.listeners = this.listeners.filter((candidate) => candidate !== listener);
      };
    },
    poll: async () => {
      this.polls++;
      return false;
    },
  };

  fire(): void {
    for (const listener of this.listeners) listener(1);
  }
}

const SONNET = { provider: "anthropic", id: "claude-sonnet-5-5" };
const OPUS = { provider: "anthropic", id: "claude-opus-5-5" };
const ASTRA = { provider: "openai-codex", id: "gpt-6.3-astra" };
const SOL = { provider: "openai-codex", id: "gpt-6.2-sol" };

function oauth(provider: string, email?: string): Row {
  return { provider, credential: { type: "oauth", email } };
}

function tombstone(id: number, provider: string, extra: Partial<Tombstone> = {}): Tombstone {
  return { id, provider, type: "oauth", cause: "invalid_grant", ...extra };
}

interface ContextOptions {
  kind?: string;
  store?: FakeStore;
  catalog?: FakeModel[];
}

function context(options: ContextOptions = {}): FakeContext {
  const catalog = options.catalog ?? [SONNET, OPUS, ASTRA, SOL];
  return {
    agent: { kind: options.kind ?? "main" },
    modelRegistry: {
      authStorage: options.store ? { credentials: options.store.credentials } : undefined,
      find: (provider, id) => catalog.find((model) => model.provider === provider && model.id === id),
      getAll: () => catalog,
    },
  };
}

interface Harness {
  alerts: AlertInput[];
  handle: AlertHandle;
  fire(event: string, payload: Record<string, unknown>, ctx: FakeContext): Promise<void>;
  clock: { now: number };
}

function harness(): Harness {
  const handlers = new Map<string, Handler>();
  const pi = {
    on: (name: string, handler: Handler) => handlers.set(name, handler),
    events: { on(name: string, handler: Handler) {
      handlers.set(name, handler);
      return () => handlers.delete(name);
    } },
  };
  const alerts: AlertInput[] = [];
  const clock = { now: 1_000_000 };
  const handle = register(pi as unknown as ExtensionAPI, {
    sink: (alert) => alerts.push(alert),
    pollMs: 0,
    debounceMs: 0,
    now: () => clock.now,
  });
  assert.ok(handle);
  return {
    alerts,
    handle,
    clock,
    fire: async (event, payload, ctx) => {
      await handlers.get(event)?.({ type: event, ...payload }, ctx);
      await handle.idle();
    },
  };
}

function spawnEvent(patterns: string[], extra: Record<string, unknown> = {}): Record<string, unknown> {
  return { agent: "task", invocationKind: "task", modelRole: "task", patterns, ...extra };
}

test("a session with no destination registers nothing and reads no credentials", () => {
  const handlers: string[] = [];
  const pi = { on: (name: string) => handlers.push(name) };
  assert.equal(register(pi as unknown as ExtensionAPI, { env: {} }), undefined);
  assert.deepEqual(handlers, []);
});

test("a login that is already disabled when the session starts is reported, active ones are recovered", async () => {
  const h = harness();
  const store = new FakeStore([oauth("openai-codex", "me@example.com")], [tombstone(7, "anthropic", { email: "me@example.com" })]);
  await h.fire("session_start", {}, context({ store }));
  assert.deepEqual(h.alerts, [
    { kind: "disabled", provider: "anthropic" },
    { kind: "recovered", provider: "openai-codex" },
  ]);
  // Nothing changed: later reads report nothing again.
  store.fire();
  await h.handle.idle();
  assert.equal(h.alerts.length, 2);
});

test("subagent sessions do no credential work", async () => {
  const h = harness();
  const store = new FakeStore([oauth("openai-codex")], [tombstone(1, "anthropic")]);
  const child = context({ kind: "sub", store });
  await h.fire("session_start", {}, child);
  await h.fire("credential_disabled", { provider: "anthropic" }, child);
  assert.equal(store.reads, 0);
  assert.deepEqual(h.alerts, []);
});

test("tombstones that are not failures are ignored", async () => {
  const h = harness();
  const store = new FakeStore(
    [oauth("anthropic", "Me@Example.com")],
    [
      tombstone(1, "anthropic", { email: "me@example.com" }), // the same account logged in again
      tombstone(2, "openai-codex", { cause: "deleted by user" }),
      tombstone(3, "openai-codex", { cause: "Replaced by a newer login" }),
      tombstone(4, "openai-codex", { type: "api_key" }),
      tombstone(5, "mcp_oauth:server"), // not a provider code
    ],
  );
  await h.fire("session_start", {}, context({ store }));
  assert.deepEqual(h.alerts, [{ kind: "recovered", provider: "anthropic" }]);
});

test("a disabled login that another session restores is reported as recovered once", async () => {
  const h = harness();
  const store = new FakeStore([oauth("openai-codex")], [tombstone(7, "anthropic")]);
  await h.fire("session_start", {}, context({ store }));
  h.alerts.length = 0;
  // Another omp process logs in again: the tombstone disappears and a login appears.
  store.disabled = [];
  store.active = [oauth("openai-codex"), oauth("anthropic")];
  store.fire();
  store.fire();
  await h.handle.idle();
  assert.deepEqual(h.alerts, [{ kind: "recovered", provider: "anthropic" }]);
  store.fire();
  await h.handle.idle();
  assert.equal(h.alerts.length, 1);
});

test("a login that disappears without a replacement is not reported as recovered", async () => {
  const h = harness();
  const store = new FakeStore([], [tombstone(7, "anthropic")]);
  await h.fire("session_start", {}, context({ store }));
  h.alerts.length = 0;
  store.disabled = [];
  store.fire();
  await h.handle.idle();
  assert.deepEqual(h.alerts, []);
});

test("credential_disabled is reported once even when the store lags, and only recovers after it settles", async () => {
  const h = harness();
  const store = new FakeStore([oauth("anthropic"), oauth("openai-codex")], []);
  const ctx = context({ store });
  await h.fire("session_start", {}, ctx);
  h.alerts.length = 0;
  await h.fire("credential_disabled", { provider: "anthropic", disabledCause: "secret cause text", email: "me@example.com" }, ctx);
  assert.deepEqual(h.alerts, [{ kind: "disabled", provider: "anthropic" }]);
  // The store has not caught up yet: a later read must neither repeat it nor call it recovered.
  store.fire();
  await h.handle.idle();
  assert.equal(h.alerts.length, 1);
  // Once the store shows the tombstone, the same login is not reported again.
  store.active = [oauth("openai-codex")];
  store.disabled = [tombstone(9, "anthropic")];
  store.fire();
  await h.handle.idle();
  assert.equal(h.alerts.length, 1);
});

test("a disable the store never confirms ends as recovered once the confirm window passes", async () => {
  const h = harness();
  const store = new FakeStore([oauth("anthropic")], []);
  const ctx = context({ store });
  await h.fire("session_start", {}, ctx);
  await h.fire("credential_disabled", { provider: "anthropic" }, ctx);
  h.clock.now += 61_000;
  store.fire();
  await h.handle.idle();
  assert.deepEqual(
    h.alerts.map((alert) => alert.kind),
    ["recovered", "disabled", "recovered"],
  );
});

test("a second disabled login is still the same provider outage", async () => {
  const h = harness();
  const store = new FakeStore([oauth("openai-codex")], [tombstone(1, "anthropic")]);
  await h.fire("session_start", {}, context({ store }));
  h.alerts.length = 0;
  store.disabled = [tombstone(1, "anthropic"), tombstone(2, "anthropic")];
  store.fire();
  await h.handle.idle();
  store.fire();
  await h.handle.idle();
  assert.deepEqual(h.alerts, []);
});

test("credential_disabled survives missing and failing stores without leaking account details", async () => {
  const store = new FakeStore([], []);
  store.credentials.listDisabled = async () => { throw new Error("private"); };
  for (const ctx of [context(), context({ store })]) {
    const h = harness();
    await h.fire("session_start", {}, ctx);
    const event = { provider: "anthropic", email: "private", disabledCause: "private" };
    await h.fire("credential_disabled", event, ctx);
    await h.fire("credential_disabled", event, ctx);
    assert.deepEqual(h.alerts, [{ kind: "disabled", provider: "anthropic" }]);
  }
});

test("a failed credential read leaves the state alone", async () => {
  const h = harness();
  const store = new FakeStore([oauth("openai-codex")], [tombstone(1, "anthropic")]);
  const ctx = context({ store });
  await h.fire("session_start", {}, ctx);
  h.alerts.length = 0;
  store.credentials.listDisabled = async () => {
    throw new Error("store busy: secret detail");
  };
  store.fire();
  await h.handle.idle();
  assert.deepEqual(h.alerts, []);
});

const from = "anthropic/claude-sonnet-5-5";
const to = "openai-codex/gpt-6.3-astra";
const substitution = { kind: "spawn", provider: "anthropic", from, to };
const progress = "task:subagent:progress";

test("concurrent children inheriting a parent model count once each, not once per frame or time window", async () => {
  const h = harness();
  const ctx = context({ store: new FakeStore([], [tombstone(1, "anthropic")]) });
  await h.fire("session_start", {}, ctx);
  for (const itemIndex of [0, 1, 2]) {
    await h.fire("before_subagent_spawn", spawnEvent([from], { parentToolCallId: "c", itemIndex }), ctx);
  }
  assert.deepEqual(h.alerts, [{ kind: "disabled", provider: "anthropic" }]);
  await h.fire(progress, { parentToolCallId: "c", index: 0, progress: { id: "a" } }, ctx);
  for (const index of [1, 0, 1, 0]) {
    await h.fire(progress, { parentToolCallId: "c", index, task: "private",
      progress: { modelOverride: [from], resolvedModelIdentity: to, resolvedModelIsFallback: false } }, ctx);
  }
  await h.fire(progress, { parentToolCallId: "c", index: 2, progress: { resolvedModel: `${from}:low` } }, ctx);
  await h.fire(progress, { parentToolCallId: "c", index: 2, progress: { resolvedModel: to } }, ctx);
  assert.deepEqual(h.alerts.slice(1), [substitution, substitution]);
});

test("eval and workpool dispatch use the observed child id and include same-provider substitutions", async () => {
  const h = harness();
  const ctx = context();
  const spawn = { invocationKind: "eval", spawnKey: "worker" };
  await h.fire("before_subagent_spawn", spawnEvent(["claude-sonnet-5-5:high"], spawn), ctx);
  await h.fire(progress, { progress: { id: "other", resolvedModel: to } }, ctx);
  await h.fire(progress, { progress: { id: "worker", resolvedModel: "anthropic/claude-opus-5-5:high" } }, ctx);
  assert.deepEqual(h.alerts, [{ ...substitution, to: "anthropic/claude-opus-5-5" }]);
});

test("only the first actual selection counts; cancelled, expired and shutdown spawns never notify", async () => {
  const h = harness();
  const ctx = context();
  const dispatch = spawnEvent([from, "openai-codex/gpt-6.2-sol"], { parentToolCallId: "call", itemIndex: 0 });
  const frame = { parentToolCallId: "call", index: 0, progress: { resolvedModel: to } };
  for (const cause of ["abort", "expire", "shutdown"]) {
    await h.fire("before_subagent_spawn", dispatch, ctx);
    if (cause === "abort") await h.fire("task:subagent:lifecycle", { ...frame, status: "aborted" }, ctx);
    if (cause === "expire") h.clock.now += 1_800_001;
    if (cause === "shutdown") await h.fire("session_shutdown", {}, ctx);
    await h.fire(progress, frame, ctx);
  }
  assert.deepEqual(h.alerts, []);
});

test("explicit models, routing overrides, retries and ambiguous selectors are not spawn substitutions", async () => {
  const h = harness();
  const ctx = context({ catalog: [SONNET, { provider: "another", id: SONNET.id }] });
  await h.fire("tool_call", { toolName: "task", toolCallId: "c", input: { tasks: [{ model: from }, {}] } }, ctx);
  await h.fire("tool_call", { toolName: "task", toolCallId: "d", input: { model: from } }, ctx);
  for (const [parentToolCallId, itemIndex, pattern, extra] of [
    ["c", 0, from, {}], ["d", 0, from, {}], ["c", 1, from, { resolvedModelRoute: "pool" }],
    ["c", 2, from, { modelOverride: [to] }], ["c", 3, from, { resolvedModelIsFallback: true }],
    ["c", 4, SONNET.id, {}], ["c", 5, "anthropic/*", {}],
  ] as const) {
    await h.fire("before_subagent_spawn", spawnEvent([pattern], { parentToolCallId, itemIndex }), ctx);
    await h.fire(progress, { parentToolCallId, index: itemIndex, progress: { resolvedModel: to, ...extra } }, ctx);
  }
  await h.fire("before_subagent_spawn", spawnEvent([from], { invocationKind: "eval", spawnKey: "x", modelRole: undefined }), ctx);
  await h.fire(progress, { progress: { id: "x", resolvedModel: to } }, ctx);
  assert.deepEqual(h.alerts, []);
});

test("a retry that falls back to another model is reported with exact identifiers", async () => {
  const h = harness();
  const ctx = context();
  await h.fire("retry_fallback_applied", { from: "anthropic/claude-sonnet-5-5:high", to: "openai-codex/gpt-6.3-astra@pin:xhigh", role: "task", reason: "secret error text" }, ctx);
  assert.deepEqual(h.alerts, [{ kind: "retry", provider: "anthropic", from: "anthropic/claude-sonnet-5-5", to: "openai-codex/gpt-6.3-astra" }]);
  await h.fire("retry_fallback_applied", { from, to, role: "task" }, ctx);
  assert.deepEqual(h.alerts, [{ ...substitution, kind: "retry" }, { ...substitution, kind: "retry" }]);
});

test("a retry on the same model, or on one that cannot be named exactly, is not reported", async () => {
  const h = harness();
  const ctx = context();
  await h.fire("retry_fallback_applied", { from: "anthropic/claude-sonnet-5-5:high", to: "anthropic/claude-sonnet-5-5:low", role: "task" }, ctx);
  await h.fire("retry_fallback_applied", { from: "openrouter/anthropic/claude-sonnet-5-5", to: "openai-codex/gpt-6.3-astra", role: "task" }, ctx);
  await h.fire("retry_fallback_applied", { from: "anthropic/claude-sonnet-5-5", to: "gpt-6.3-astra", role: "task" }, ctx);
  await h.fire("retry_fallback_applied", { from: 7, to: null, role: "task" }, ctx);
  assert.deepEqual(h.alerts, []);
});

test("retries inside a subagent session are reported too", async () => {
  const h = harness();
  await h.fire("retry_fallback_applied", { from: "anthropic/claude-sonnet-5-5", to: "openai-codex/gpt-6.2-sol", role: "task" }, context({ kind: "sub" }));
  assert.equal(h.alerts.length, 1);
});

test("shutting the session down stops reading credentials", async () => {
  const h = harness();
  const store = new FakeStore([oauth("openai-codex")], []);
  const ctx = context({ store });
  await h.fire("session_start", {}, ctx);
  assert.equal(store.listeners.length, 1);
  await h.fire("session_shutdown", {}, ctx);
  assert.equal(store.listeners.length, 0);
});

test("a failing handler dependency never throws into the agent", async () => {
  const h = harness();
  const ctx = context();
  ctx.modelRegistry.find = () => {
    throw new Error("boom");
  };
  await h.fire("before_subagent_spawn", spawnEvent(["anthropic/claude-sonnet-5-5"]), ctx);
  await h.fire("retry_fallback_applied", { from: "anthropic/claude-sonnet-5-5", to: "openai-codex/gpt-6.3-astra", role: "task" }, ctx);
  await h.fire("session_start", {}, { ...ctx, modelRegistry: { ...ctx.modelRegistry, authStorage: { credentials: { list: () => { throw new Error("x"); }, listDisabled: async () => [] } } } });
  assert.equal(h.alerts.length, 1); // the retry; nothing else could be established
});

// End to end through the real sender: environment variables only, a private herdr socket and a
// recording stand-in for the gateway binary.
test("alerts reach the gateway binary found through the environment", async () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "beardr-omp-ext-"));
  const socket = path.join(directory, "herdr.sock");
  const server = net.createServer((connection) => {
    let data = "";
    connection.on("data", (chunk) => {
      data += chunk;
      if (!data.includes("\n")) return;
      const request: { id: string; params: { pane_id: string } } = JSON.parse(data);
      connection.end(`${JSON.stringify({ id: request.id, result: { pane: { pane_id: request.params.pane_id, terminal_id: "t-77" } } })}\n`);
    });
    connection.on("error", () => {});
  });
  await new Promise<void>((resolve) => server.listen(socket, resolve));
  const out = path.join(directory, "out");
  fs.mkdirSync(out);
  const bin = path.join(directory, "gateway");
  fs.writeFileSync(bin, `#!/bin/sh\nprintf '%s ' "$#" "$1" >> "${out}/args"\ncat >> "${out}/stdin"\n`, { mode: 0o755 });
  const handlers = new Map<string, Handler>();
  const handle = register({ on: (name: string, handler: Handler) => handlers.set(name, handler),
    events: { on: () => () => {} } } as unknown as ExtensionAPI, {
    env: { BEARDR_GATEWAY_BIN: bin, HERDR_SOCKET_PATH: socket, HERDR_PANE_ID: "w2:p3", PATH: process.env.PATH },
  });
  try {
    assert.ok(handle);
    await handlers.get("retry_fallback_applied")?.(
      { type: "retry_fallback_applied", from: "anthropic/claude-sonnet-5-5", to: "openai-codex/gpt-6.3-astra", role: "task" },
      context(),
    );
    await handle.idle();
    assert.equal(fs.readFileSync(path.join(out, "args"), "utf8"), "1 omp-alert ");
    const line = fs.readFileSync(path.join(out, "stdin"), "utf8");
    assert.ok(line.endsWith("\n"));
    const { id, ...body } = JSON.parse(line);
    assert.match(id, /^[0-9a-f]{32}$/);
    assert.deepEqual(body, {
      pane: "w2:p3",
      terminal: "t-77",
      kind: "retry",
      provider: "anthropic",
      from: "anthropic/claude-sonnet-5-5",
      to: "openai-codex/gpt-6.3-astra",
    });
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(directory, { recursive: true, force: true });
  }
});
