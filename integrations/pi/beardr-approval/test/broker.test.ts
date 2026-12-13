import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { ApprovalBroker, MAX_REPLY_BYTES, reviewDetail, socketName } from "../broker.ts";

const created: string[] = [];
test.after(() => created.forEach((dir) => fs.rmSync(dir, { recursive: true, force: true })));

function tempDirectory(mode = 0o700): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "beardr-approval-"));
  fs.chmodSync(dir, mode);
  created.push(dir);
  return dir;
}

function talk(socketPath: string, line: string): Promise<any> {
  return new Promise((resolve, reject) => {
    const socket = net.createConnection(socketPath);
    let data = "";
    socket.on("connect", () => socket.write(line));
    socket.on("data", (chunk) => (data += chunk));
    socket.on("close", () => (data ? resolve(JSON.parse(data)) : resolve(undefined)));
    socket.on("error", reject);
  });
}

const rpc = (socketPath: string, message: object) => talk(socketPath, `${JSON.stringify(message)}\n`);

async function started(extra: Partial<ConstructorParameters<typeof ApprovalBroker>[0]> = {}) {
  const directory = tempDirectory();
  const broker = new ApprovalBroker({ directory, herdrSocket: "/tmp/herdr.sock", paneId: "w1:p1", ...extra });
  assert.equal(await broker.start(), true);
  return { broker, directory, socket: broker.path! };
}

/** A prompt the test settles by hand; it records whether the broker closed it. */
function prompt() {
  let answer!: (approved: boolean) => void;
  const state = { closed: false, called: false };
  const ask = (signal: AbortSignal) => {
    state.called = true;
    signal.addEventListener("abort", () => (state.closed = true), { once: true });
    return new Promise<boolean>((resolve) => {
      answer = resolve;
      signal.addEventListener("abort", () => resolve(false), { once: true });
    });
  };
  return { ask, state, answer: (approved: boolean) => answer(approved) };
}

test("socket name matches the gateway derivation", () => {
  // The same vector is asserted in the gateway's tests.
  assert.equal(socketName("/tmp/herdr.sock", "w1:p1"), "1567cc809255fd68382d1c5476fa68a3.sock");
  assert.notEqual(socketName("/tmp/other.sock", "w1:p1"), socketName("/tmp/herdr.sock", "w1:p1"));
});

test("the request is pending before the prompt opens and is applied once", async () => {
  const { broker, socket } = await started();
  const local = prompt();
  let seenInAsk: unknown;
  const outcome = broker.request({
    tool: "bash",
    detail: "ls -la",
    ask: (signal) => {
      seenInAsk = broker.pending();
      return local.ask(signal);
    },
  });
  const pending = (await rpc(socket, { v: 2, op: "pending" })).pending;
  assert.deepEqual(seenInAsk, pending);
  assert.match(pending.request_id, /^[0-9a-f]{32}$/);
  assert.equal(pending.tool, "bash");

  const described = await rpc(socket, { v: 2, op: "describe", request_id: pending.request_id });
  assert.deepEqual(described, {
    ok: true,
    request: {
      request_id: pending.request_id,
      tool: "bash",
      detail: "ls -la",
      expires_at_ms: pending.expires_at_ms,
      review: described.request.review,
    },
  });
  assert.match(described.request.review, /^[0-9a-f]{32}$/);
  assert.deepEqual(
    Object.keys(pending).sort(),
    ["expires_at_ms", "request_id", "tool"],
    "pending carries neither the content nor the review token",
  );
  const decided = await rpc(socket, { v: 2, op: "decide", request_id: pending.request_id, review: described.request.review, decision: "approve" });
  assert.deepEqual(decided, { ok: true, result: "applied" });
  assert.deepEqual(await outcome, { kind: "approved", source: "remote" });
  assert.equal(local.state.closed, true, "a remote answer closes the local prompt");
  // Reuse of the same identifier is refused, and nothing is pending any more.
  const again = await rpc(socket, { v: 2, op: "decide", request_id: pending.request_id, review: described.request.review, decision: "approve" });
  assert.deepEqual(again, { ok: false, error: "stale" });
  assert.equal((await rpc(socket, { v: 2, op: "pending" })).pending, null);
  await broker.stop();
});

test("a local answer wins and later remote decisions are stale", async () => {
  const { broker, socket } = await started();
  const local = prompt();
  const outcome = broker.request({ tool: "bash", ask: local.ask });
  const id = broker.pending()!.request_id;
  local.answer(false);
  assert.deepEqual(await outcome, { kind: "denied", source: "local" });
  const late = await rpc(socket, { v: 2, op: "decide", request_id: id, decision: "approve" });
  assert.deepEqual(late, { ok: false, error: "stale" });
  await broker.stop();
});

test("a wrong, malformed or unknown decision leaves the request pending", async () => {
  const { broker, socket } = await started();
  const local = prompt();
  const outcome = broker.request({ tool: "bash", ask: local.ask });
  const id = broker.pending()!.request_id;
  const other = id.replace(/^./, id[0] === "0" ? "1" : "0");
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: other, decision: "approve" }), { ok: false, error: "stale" });
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: id, decision: "maybe" }), { ok: false, error: "invalid" });
  assert.deepEqual(await rpc(socket, { v: 1, op: "pending" }), { ok: false, error: "invalid" });
  assert.deepEqual(await rpc(socket, { v: 2, op: "other" }), { ok: false, error: "invalid" });
  assert.deepEqual(await talk(socket, "not json\n"), { ok: false, error: "invalid" });
  assert.equal(await talk(socket, `${"x".repeat(2000)}\n`), undefined, "an oversized line is dropped");
  assert.equal(broker.pending()?.request_id, id);
  local.answer(true);
  assert.deepEqual(await outcome, { kind: "approved", source: "local" });
  await broker.stop();
});

test("an aborted agent run cancels the request and its identifier", async () => {
  const { broker, socket } = await started();
  const run = new AbortController();
  const local = prompt();
  const outcome = broker.request({ tool: "bash", ask: local.ask, signal: run.signal });
  const id = broker.pending()!.request_id;
  run.abort();
  assert.deepEqual(await outcome, { kind: "cancelled" });
  assert.equal(local.state.closed, true);
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: id, decision: "approve" }), { ok: false, error: "stale" });
  // A run that is already aborted never opens a prompt.
  const never = prompt();
  assert.deepEqual(await broker.request({ tool: "bash", ask: never.ask, signal: run.signal }), { kind: "cancelled" });
  assert.equal(never.state.called, false);
  await broker.stop();
});

test("remote decisions expire while the local prompt stays usable", async () => {
  let clock = 1_000;
  const { broker, socket } = await started({ now: () => clock, remoteWindowMs: 500 });
  const local = prompt();
  const outcome = broker.request({ tool: "bash", ask: local.ask });
  const id = broker.pending()!.request_id;
  assert.equal(broker.pending()!.expires_at_ms, 1_500);
  clock = 1_500;
  assert.equal(broker.pending(), undefined);
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: id, decision: "approve" }), { ok: false, error: "stale" });
  local.answer(true);
  assert.deepEqual(await outcome, { kind: "approved", source: "local" });
  await broker.stop();
});

test("queued requests are not offered until they are on screen, and replaced ids stay stale", async () => {
  const { broker, socket } = await started();
  const first = prompt();
  const second = prompt();
  const firstOutcome = broker.request({ tool: "bash", detail: "ls", ask: first.ask });
  const secondOutcome = broker.request({ tool: "write", detail: "{}", ask: second.ask });
  const firstId = broker.pending()!.request_id;
  assert.equal(second.state.called, false);
  first.answer(true);
  assert.deepEqual(await firstOutcome, { kind: "approved", source: "local" });
  await new Promise((resolve) => setImmediate(resolve));
  const next = broker.pending()!;
  assert.equal(next.tool, "write");
  assert.notEqual(next.request_id, firstId);
  // The first request's identifier cannot approve the second request.
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: firstId, decision: "approve" }), { ok: false, error: "stale" });
  assert.equal(broker.pending()!.request_id, next.request_id);
  // The first request's token is not the second one's, even for the right identifier.
  const firstReview = "f".repeat(32);
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: next.request_id, review: firstReview, decision: "deny" }), { ok: false, error: "invalid" });
  const review = (await rpc(socket, { v: 2, op: "describe", request_id: next.request_id })).request.review;
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: next.request_id, review, decision: "deny" }), { ok: true, result: "applied" });
  assert.deepEqual(await secondOutcome, { kind: "denied", source: "remote" });
  await broker.stop();
});

test("stopping cancels the active request and removes the socket", async () => {
  const { broker, socket } = await started();
  const local = prompt();
  const outcome = broker.request({ tool: "bash", ask: local.ask });
  await broker.stop();
  assert.deepEqual(await outcome, { kind: "cancelled" });
  assert.equal(fs.existsSync(socket), false);
});

test("the socket is private and a shared directory is refused without losing local prompts", async () => {
  const { broker, socket } = await started();
  assert.equal(fs.statSync(socket).mode & 0o077, 0);
  await broker.stop();

  const shared = tempDirectory(0o755);
  const open = new ApprovalBroker({ directory: shared, herdrSocket: "/s", paneId: "p" });
  assert.equal(await open.start(), false);
  const local = prompt();
  const outcome = open.request({ tool: "bash", ask: local.ask });
  assert.equal(open.pending()?.tool, "bash");
  local.answer(true);
  assert.deepEqual(await outcome, { kind: "approved", source: "local" });
});

test("a stale socket file is replaced but a live one is never taken over", async () => {
  const directory = tempDirectory();
  const stale = path.join(directory, socketName("/s", "p"));
  const old = net.createServer().listen(stale);
  await new Promise((resolve) => old.once("listening", resolve));
  // Closing the server leaves the file behind only when it is killed; emulate by recreating.
  const live = new ApprovalBroker({ directory, herdrSocket: "/s", paneId: "p" });
  assert.equal(await live.start(), false, "another process answers on the socket");
  await new Promise((resolve) => old.close(resolve));
  fs.writeFileSync(stale, "");
  assert.equal(await live.start(), true, "a dead file is replaced");
  await live.stop();
});

/** Raises a request with the given content and returns what the gateway sees. */
async function raised(detail: string | undefined, extra: Partial<ConstructorParameters<typeof ApprovalBroker>[0]> = {}) {
  const started_ = await started(extra);
  const local = prompt();
  const outcome = started_.broker.request({ tool: "bash", detail, ask: local.ask });
  const id = started_.broker.pending()!.request_id;
  return { ...started_, local, outcome, id };
}

test("a decision without the right review token is invalid and the request keeps waiting", async () => {
  const { broker, socket, local, outcome, id } = await raised("echo hi");
  const review = (await rpc(socket, { v: 2, op: "describe", request_id: id })).request.review as string;
  const wrong = review.replace(/^./, review[0] === "0" ? "1" : "0");
  const bad: unknown[] = [undefined, null, "", wrong, review.toUpperCase(), review.slice(1), `${review}0`, 7, [review]];
  for (const value of bad) {
    const reply = await rpc(socket, { v: 2, op: "decide", request_id: id, review: value, decision: "approve" });
    assert.deepEqual(reply, { ok: false, error: "invalid" }, JSON.stringify(value));
  }
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: id, decision: "approve" }), { ok: false, error: "invalid" });
  assert.equal(broker.pending()?.request_id, id, "still waiting");
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: id, review, decision: "approve" }), { ok: true, result: "applied" });
  assert.deepEqual(await outcome, { kind: "approved", source: "remote" });
  // The token cannot be used again, nor for the next request.
  assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: id, review, decision: "deny" }), { ok: false, error: "stale" });
  void local;
  await broker.stop();
});

test("version 1 messages never apply a decision", async () => {
  const { broker, socket, local, outcome, id } = await raised("echo hi");
  const review = (await rpc(socket, { v: 2, op: "describe", request_id: id })).request.review;
  for (const message of [
    { v: 1, op: "pending" },
    { v: 1, op: "describe", request_id: id },
    { v: 1, op: "decide", request_id: id, decision: "approve" },
    { v: 1, op: "decide", request_id: id, review, decision: "approve" },
    { op: "decide", request_id: id, review, decision: "approve" },
  ]) {
    assert.deepEqual(await rpc(socket, message), { ok: false, error: "invalid" }, JSON.stringify(message));
  }
  assert.equal(broker.pending()?.request_id, id);
  local.answer(false);
  assert.deepEqual(await outcome, { kind: "denied", source: "local" });
  await broker.stop();
});

test("describe answers only for the request on screen", async () => {
  let clock = 1_000;
  const { broker, socket, local, outcome, id } = await raised("echo hi", { now: () => clock, remoteWindowMs: 500 });
  const queued = broker.request({ tool: "bash", detail: "echo queued", ask: prompt().ask });
  const other = id.replace(/^./, id[0] === "0" ? "1" : "0");
  assert.deepEqual(await rpc(socket, { v: 2, op: "describe", request_id: other }), { ok: false, error: "stale" });
  assert.deepEqual(await rpc(socket, { v: 2, op: "describe" }), { ok: false, error: "stale" });
  assert.deepEqual(await rpc(socket, { v: 2, op: "describe", request_id: 5 }), { ok: false, error: "stale" });
  clock = 1_500;
  assert.deepEqual(await rpc(socket, { v: 2, op: "describe", request_id: id }), { ok: false, error: "stale" });
  clock = 1_000;
  local.answer(true);
  await outcome;
  assert.deepEqual(await rpc(socket, { v: 2, op: "describe", request_id: id }), { ok: false, error: "stale" });
  void queued;
  await broker.stop();
});

test("content that cannot be shown whole gets no token and cannot be decided remotely", async () => {
  const limit = (detail: string) => {
    const probe = { ok: true, request: { request_id: "0".repeat(32), tool: "bash", detail, expires_at_ms: 1_800_000_000_000, review: "0".repeat(32) } };
    return Buffer.byteLength(JSON.stringify(probe), "utf8") + 1;
  };
  // The largest command whose reply, newline included, is exactly MAX_REPLY_BYTES.
  let fits = "a".repeat(MAX_REPLY_BYTES - limit(""));
  assert.equal(limit(fits), MAX_REPLY_BYTES);
  for (const [detail, reviewable] of [
    [fits, true],
    [`${fits}a`, false],
    [`${fits.slice(1)}é`, false], // two bytes for the last character
    [undefined, false],
    ["", false],
    ["echo \ud800", false], // a lone surrogate would change on the wire
  ] as [string | undefined, boolean][]) {
    const { broker, socket, local, outcome, id } = await raised(detail, { now: () => 1_800_000_000_000 - 600_000 });
    // 1_800_000_000_000 - 600_000 + 10 min keeps the expiry at the probe's value.
    const reply = await rpc(socket, { v: 2, op: "describe", request_id: id });
    if (reviewable) {
      assert.equal(reply.ok, true);
      assert.equal(reply.request.detail, detail);
      assert.equal(reply.request.expires_at_ms, 1_800_000_000_000);
    } else {
      assert.deepEqual(reply, { ok: false, error: "unreviewable" }, String(detail?.length));
      for (const review of [undefined, "0".repeat(32)]) {
        assert.deepEqual(await rpc(socket, { v: 2, op: "decide", request_id: id, review, decision: "deny" }), { ok: false, error: "invalid" });
      }
      assert.equal(broker.pending()?.request_id, id, "the local prompt still decides");
    }
    local.answer(false);
    await outcome;
    await broker.stop();
  }
});

test("review content is the exact command or the whole tool input, never altered", () => {
  assert.equal(reviewDetail("bash", { command: "rm -rf /tmp/x && echo \u202e" }), "rm -rf /tmp/x && echo \u202e");
  assert.equal(reviewDetail("bash", { command: "a".repeat(5000) }), "a".repeat(5000), "length is the broker's decision");
  assert.equal(reviewDetail("bash", { command: "" }), undefined);
  assert.equal(reviewDetail("bash", { command: 5 }), undefined);
  assert.equal(reviewDetail("bash", undefined), undefined);
  assert.equal(reviewDetail("bash", { command: "echo \ud83d" }), undefined, "unpaired surrogate");
  assert.equal(reviewDetail("bash", { command: "echo 😀" }), "echo 😀", "a surrogate pair is kept");
  assert.equal(reviewDetail("write", { path: "a", content: "b" }), '{"path":"a","content":"b"}');
  assert.equal(reviewDetail("write", { command: "ls" }), '{"command":"ls"}', "only bash shows its command alone");
  assert.equal(reviewDetail("write", undefined), undefined);
  const circular: any = {};
  circular.self = circular;
  assert.equal(reviewDetail("write", circular), undefined);
  assert.equal(reviewDetail("write", { n: 1n }), undefined);
});
