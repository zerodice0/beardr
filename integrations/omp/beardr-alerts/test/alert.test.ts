import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  AlertSender,
  MAX_PAYLOAD_BYTES,
  destination,
  encodeAlert,
  gatewayEnv,
  parseModelRef,
  queryTerminal,
  validAlert,
} from "../alert.ts";

function dest(env: NodeJS.ProcessEnv) {
  const found = destination(env);
  assert.ok(found);
  return found;
}

const created: string[] = [];
test.after(() => created.forEach((directory) => fs.rmSync(directory, { recursive: true, force: true })));

function dir(): string {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "beardr-omp-"));
  fs.chmodSync(directory, 0o700);
  created.push(directory);
  return directory;
}

const ID = "0123456789abcdef0123456789abcdef";

test("parseModelRef keeps only the exact provider/model", () => {
  assert.equal(parseModelRef("anthropic/claude-sonnet-5-5")?.ref, "anthropic/claude-sonnet-5-5");
  assert.equal(parseModelRef("anthropic/claude-sonnet-5-5:high")?.ref, "anthropic/claude-sonnet-5-5");
  assert.equal(parseModelRef("openai-codex/gpt-6.3-astra:fast:xhigh")?.ref, "openai-codex/gpt-6.3-astra");
  assert.equal(parseModelRef("openrouter/glm-4.7@cerebras:high")?.ref, "openrouter/glm-4.7");
  assert.equal(parseModelRef("openrouter/glm-4.7:high@cerebras")?.ref, "openrouter/glm-4.7");
  // Not provider-qualified, not a valid identifier, or a glob: nothing to report.
  assert.equal(parseModelRef("claude-sonnet"), undefined);
  assert.equal(parseModelRef("openrouter/z-ai/glm-4.7"), undefined);
  assert.equal(parseModelRef("anthropic/claude-*"), undefined);
  assert.equal(parseModelRef("anthropic/"), undefined);
  assert.equal(parseModelRef(`anthropic/${"m".repeat(49)}`), undefined);
  assert.equal(parseModelRef("/model"), undefined);
});

test("parseModelRef never trims an id the registry really has", () => {
  const literal = (provider: string, id: string) => provider === "x" && (id === "m:high" || id === "m@host");
  assert.equal(parseModelRef("x/m:high", literal), undefined); // ':' is not a valid identifier character
  assert.equal(parseModelRef("x/m@host", literal), undefined);
  assert.equal(parseModelRef("x/m:high", () => false)?.ref, "x/m");
});

test("encodeAlert writes only the fixed fields and never exceeds 350 bytes", () => {
  const disabled = encodeAlert(ID, "w1:p1", "t1", { kind: "disabled", provider: "anthropic", from: "anthropic/x", to: "a/b" });
  assert.deepEqual(JSON.parse(disabled as string), { id: ID, pane: "w1:p1", terminal: "t1", kind: "disabled", provider: "anthropic" });
  const spawn = encodeAlert(ID, "w1:p1", "t1", {
    kind: "spawn",
    provider: "anthropic",
    from: "anthropic/claude-sonnet-5-5",
    to: "openai-codex/gpt-6.3-astra",
  });
  assert.deepEqual(JSON.parse(spawn as string), {
    id: ID,
    pane: "w1:p1",
    terminal: "t1",
    kind: "spawn",
    provider: "anthropic",
    from: "anthropic/claude-sonnet-5-5",
    to: "openai-codex/gpt-6.3-astra",
  });
  assert.ok(!(spawn as string).includes("\n"));
  const longest = { kind: "retry", provider: "p".repeat(48), from: `${"p".repeat(48)}/${"m".repeat(48)}`, to: `${"q".repeat(48)}/${"n".repeat(48)}` } as const;
  const line = encodeAlert(ID, "w".repeat(64), "t".repeat(64), longest);
  assert.ok(line === undefined || Buffer.byteLength(line) <= MAX_PAYLOAD_BYTES);
});

test("alerts that break the contract are refused", () => {
  const spawn = { kind: "spawn", provider: "anthropic", from: "anthropic/m", to: "openai-codex/n" } as const;
  assert.equal(validAlert(spawn), true);
  assert.equal(validAlert({ ...spawn, to: spawn.from }), false);
  assert.equal(validAlert({ ...spawn, from: "openai-codex/m" }), false); // provider must match from
  assert.equal(validAlert({ ...spawn, to: undefined }), false);
  assert.equal(validAlert({ ...spawn, from: undefined }), false);
  assert.equal(validAlert({ ...spawn, to: "openai-codex/n:high" }), false); // exact identifiers only
  assert.equal(validAlert({ kind: "retry", provider: "anthropic", from: "anthropic/m" }), false);
  assert.equal(validAlert({ kind: "disabled", provider: "bad provider" }), false);
  assert.equal(validAlert({ kind: "disabled", provider: "-x" }), false);
  assert.equal(validAlert({ kind: "other" as never, provider: "anthropic" }), false);
  assert.equal(encodeAlert("ABC", "p", "t", { kind: "disabled", provider: "anthropic" }), undefined);
  assert.equal(encodeAlert(ID, "p q", "t", { kind: "disabled", provider: "anthropic" }), undefined);
  assert.equal(encodeAlert(ID, "p", "", { kind: "disabled", provider: "anthropic" }), undefined);
});

test("destination needs the gateway binary, herdr socket and pane, all absolute", () => {
  const env = { BEARDR_GATEWAY_BIN: "/opt/beardr", HERDR_SOCKET_PATH: "/run/herdr.sock", HERDR_PANE_ID: "w1:p2" };
  assert.deepEqual(destination(env), { bin: "/opt/beardr", socket: "/run/herdr.sock", pane: "w1:p2" });
  assert.equal(destination({}), undefined);
  assert.equal(destination({ ...env, BEARDR_GATEWAY_BIN: undefined }), undefined);
  assert.equal(destination({ ...env, BEARDR_GATEWAY_BIN: "beardr" }), undefined);
  assert.equal(destination({ ...env, HERDR_SOCKET_PATH: "herdr.sock" }), undefined);
  assert.equal(destination({ ...env, HERDR_PANE_ID: "" }), undefined);
  assert.equal(destination({ ...env, HERDR_PANE_ID: "a b" }), undefined);
  assert.equal(destination({ ...env, HERDR_PANE_ID: "p/q" }), undefined);
});

test("gatewayEnv passes herdr and beardr variables but not the agent's secrets", () => {
  const out = gatewayEnv({
    HERDR_SOCKET_PATH: "/s",
    HERDR_PANE_ID: "p",
    BEARDR_STATE_DIR: "/state",
    XDG_STATE_HOME: "/x",
    HOME: "/home/u",
    PATH: "/bin",
    ANTHROPIC_API_KEY: "secret",
    OPENAI_API_KEY: "secret",
    AWS_SECRET_ACCESS_KEY: "secret",
    HERDR_TOKEN: "secret",
    BEARDR_SECRET: "secret",
    XDG_OTHER: "secret",
  });
  assert.deepEqual(Object.keys(out).sort(), ["BEARDR_STATE_DIR", "HERDR_PANE_ID", "HERDR_SOCKET_PATH", "HOME", "XDG_STATE_HOME"]);
});

interface HerdrRequest {
  id: string;
  method: string;
  params: { pane_id: string };
}

interface Herdr {
  socket: string;
  requests: HerdrRequest[];
  close(): Promise<void>;
}

/**
 * A herdr stand-in on a private socket: answers pane.get with `terminal` once per connection.
 * `delayMs` really delays the reply: the lookup timeout is wall-clock behaviour that a fake
 * clock cannot exercise against a live socket.
 */
async function herdr(directory: string, terminal: string | undefined, delayMs = 0, replyPane?: string): Promise<Herdr> {
  const socket = path.join(directory, "herdr.sock");
  const requests: HerdrRequest[] = [];
  const server = net.createServer((connection) => {
    let data = "";
    connection.on("data", (chunk) => {
      data += chunk;
      if (!data.includes("\n")) return;
      const request: HerdrRequest = JSON.parse(data.slice(0, data.indexOf("\n")));
      requests.push(request);
      const reply =
        terminal === undefined
          ? { id: request.id, error: { code: "pane_not_found", message: "x" } }
          : { id: request.id, result: { pane: { pane_id: replyPane ?? request.params.pane_id, terminal_id: terminal } } };
      setTimeout(() => connection.end(`${JSON.stringify(reply)}\n`), delayMs);
    });
    connection.on("error", () => {});
  });
  await new Promise<void>((resolve) => server.listen(socket, resolve));
  return { socket, requests, close: () => new Promise<void>((resolve) => server.close(() => resolve())) };
}

/** A gateway stand-in that records its arguments, selected environment and stdin per run. */
function gateway(directory: string): { bin: string; runs(): { argc: string; arg1: string; state: string; secret: string; pane: string; stdin: string }[] } {
  const out = path.join(directory, "runs");
  fs.mkdirSync(out);
  const bin = path.join(directory, "beardr-gateway");
  fs.writeFileSync(
    bin,
    `#!/bin/sh
d="${out}/$$"
mkdir "$d"
printf '%s' "$#" > "$d/argc"
printf '%s' "$1" > "$d/arg1"
printf '%s' "\${BEARDR_STATE_DIR-}" > "$d/state"
printf '%s' "\${OMP_TEST_SECRET-unset}" > "$d/secret"
printf '%s' "\${HERDR_PANE_ID-}" > "$d/pane"
cat > "$d/stdin"
`,
    { mode: 0o755 },
  );
  fs.chmodSync(bin, 0o755);
  return {
    bin,
    runs: () =>
      fs.readdirSync(out).map((name) => {
        const read = (file: string) => fs.readFileSync(path.join(out, name, file), "utf8");
        return { argc: read("argc"), arg1: read("arg1"), state: read("state"), secret: read("secret"), pane: read("pane"), stdin: read("stdin") };
      }),
  };
}

test("queryTerminal asks herdr pane.get and returns the terminal id", async () => {
  const directory = dir();
  const server = await herdr(directory, "t-42");
  try {
    assert.equal(await queryTerminal(server.socket, "w1:p2", 2000), "t-42");
    assert.deepEqual(server.requests, [{ id: "beardr-omp-alert", method: "pane.get", params: { pane_id: "w1:p2" } }]);
  } finally {
    await server.close();
  }
});

test("queryTerminal gives up on errors, a missing socket and a silent herdr", async () => {
  const directory = dir();
  const rejecting = await herdr(directory, undefined);
  try {
    assert.equal(await queryTerminal(rejecting.socket, "p", 2000), undefined);
  } finally {
    await rejecting.close();
  }
  assert.equal(await queryTerminal(path.join(directory, "absent.sock"), "p", 2000), undefined);
  const other = await herdr(directory, "t1", 0, "other");
  try {
    assert.equal(await queryTerminal(other.socket, "p", 2000), undefined);
  } finally {
    await other.close();
  }
  const slow = await herdr(directory, "t1", 500);
  try {
    assert.equal(await queryTerminal(slow.socket, "p", 50), undefined);
  } finally {
    await slow.close();
  }
});

test("the sender runs the gateway binary with one argument and one JSON line on stdin", async () => {
  const directory = dir();
  const server = await herdr(directory, "t-9");
  const fake = gateway(directory);
  const env = {
    BEARDR_GATEWAY_BIN: fake.bin,
    HERDR_SOCKET_PATH: server.socket,
    HERDR_PANE_ID: "w1:p2",
    BEARDR_STATE_DIR: "/state/dir",
    OMP_TEST_SECRET: "must-not-leak",
    PATH: process.env.PATH,
  };
  try {
    const sender = new AlertSender(dest(env), env);
    sender.send({ kind: "spawn", provider: "anthropic", from: "anthropic/claude-sonnet-5-5", to: "openai-codex/gpt-6.3-astra" });
    sender.send({ kind: "recovered", provider: "anthropic" });
    sender.send({ kind: "disabled", provider: "bad provider" }); // contract violation: never delivered
    await sender.idle();
    const runs = fake.runs();
    assert.equal(runs.length, 2);
    for (const run of runs) {
      assert.equal(run.argc, "1");
      assert.equal(run.arg1, "omp-alert");
      assert.equal(run.state, "/state/dir");
      assert.equal(run.pane, "w1:p2");
      assert.equal(run.secret, "unset");
      assert.ok(run.stdin.endsWith("\n"));
      assert.equal(run.stdin.indexOf("\n"), run.stdin.length - 1);
      assert.ok(Buffer.byteLength(run.stdin.trimEnd()) <= MAX_PAYLOAD_BYTES);
    }
    const bodies = runs.map((run) => JSON.parse(run.stdin)).sort((a, b) => a.kind.localeCompare(b.kind));
    assert.match(bodies[0].id, /^[0-9a-f]{32}$/);
    assert.notEqual(bodies[0].id, bodies[1].id);
    assert.deepEqual(
      bodies.map(({ id: _id, ...rest }) => rest),
      [
        { pane: "w1:p2", terminal: "t-9", kind: "recovered", provider: "anthropic" },
        {
          pane: "w1:p2",
          terminal: "t-9",
          kind: "spawn",
          provider: "anthropic",
          from: "anthropic/claude-sonnet-5-5",
          to: "openai-codex/gpt-6.3-astra",
        },
      ],
    );
    // The terminal id is looked up once and reused.
    assert.equal(server.requests.length, 1);
  } finally {
    await server.close();
  }
});

test("the sender drops alerts when herdr or the binary is unusable, and does not hammer herdr", async () => {
  const directory = dir();
  const rejecting = await herdr(directory, undefined);
  const fake = gateway(directory);
  const env = { BEARDR_GATEWAY_BIN: fake.bin, HERDR_SOCKET_PATH: rejecting.socket, HERDR_PANE_ID: "p1" };
  try {
    const sender = new AlertSender(dest(env), env, { failureBackoffMs: 60_000 });
    sender.send({ kind: "recovered", provider: "anthropic" });
    await sender.idle();
    sender.send({ kind: "recovered", provider: "anthropic" });
    await sender.idle();
    assert.equal(fake.runs().length, 0);
    assert.equal(rejecting.requests.length, 1); // the second alert hit the failure backoff
  } finally {
    await rejecting.close();
  }
  const working = await herdr(directory, "t1");
  try {
    const missing = { ...env, HERDR_SOCKET_PATH: working.socket, BEARDR_GATEWAY_BIN: path.join(directory, "absent") };
    const sender = new AlertSender(dest(missing), missing);
    sender.send({ kind: "recovered", provider: "anthropic" });
    await sender.idle();
    assert.equal(fake.runs().length, 0);
  } finally {
    await working.close();
  }
});

test("the sender bounds its queue", async () => {
  const directory = dir();
  const server = await herdr(directory, "t1");
  const fake = gateway(directory);
  const env = { BEARDR_GATEWAY_BIN: fake.bin, HERDR_SOCKET_PATH: server.socket, HERDR_PANE_ID: "p1" };
  try {
    const sender = new AlertSender(dest(env), env, { maxQueue: 2 });
    for (let index = 0; index < 6; index++) sender.send({ kind: "recovered", provider: `p${index}` });
    await sender.idle();
    // The first alert leaves the queue as soon as it is sent; the queue then holds two more.
    assert.equal(fake.runs().length, 3);
  } finally {
    await server.close();
  }
});
