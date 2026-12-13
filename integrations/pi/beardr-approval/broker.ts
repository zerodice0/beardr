// Request broker for the beardr approval extension. It has no dependency on pi, so it can be
// tested on its own: the extension in index.ts only wires it to pi's tool_call event.
//
// The broker owns the lifetime of every approval request it raises. A decision that arrives
// over the socket is applied only when it names the request that is pending right now, and a
// request can be decided once. Everything else is answered "stale".

import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";

export type Decision = "approve" | "deny";
export type Outcome =
  | { kind: "approved"; source: "local" | "remote" }
  | { kind: "denied"; source: "local" | "remote" }
  | { kind: "cancelled" };

export interface Pending {
  request_id: string;
  tool: string;
  expires_at_ms: number;
}

export interface BrokerOptions {
  /** Directory that holds the per-pane sockets. Created 0700 when missing. */
  directory: string;
  herdrSocket: string;
  paneId: string;
  /** How long a remote decision is accepted. The local dialog stays open after that. */
  remoteWindowMs?: number;
  now?: () => number;
}

export interface RequestInput {
  tool: string;
  /** Shows the local prompt. Must settle with the user's answer, or reject/resolve when aborted. */
  ask: (signal: AbortSignal) => Promise<boolean>;
  /** The agent run was aborted; the request is cancelled. */
  signal?: AbortSignal;
}

interface Active {
  id: string;
  tool: string;
  expiresAt: number;
  settle: (outcome: Outcome) => void;
}

const FINISHED_KEEP = 64;
const LINE_LIMIT = 1024;
const SOCKET_TIMEOUT_MS = 2000;
export const DEFAULT_REMOTE_WINDOW_MS = 10 * 60 * 1000;

/** The name the gateway derives from the same two values. */
export function socketName(herdrSocket: string, paneId: string): string {
  const hash = createHash("sha256");
  hash.update(Buffer.from(herdrSocket, "utf8"));
  hash.update(Buffer.from([0]));
  hash.update(Buffer.from(paneId, "utf8"));
  return `${hash.digest("hex").slice(0, 32)}.sock`;
}

/** The directory the gateway looks in; the same override and defaults as the gateway. */
export function defaultDirectory(env: NodeJS.ProcessEnv = process.env): string | undefined {
  if (env.BEARDR_APPROVAL_DIR) return env.BEARDR_APPROVAL_DIR;
  if (env.XDG_RUNTIME_DIR) return path.join(env.XDG_RUNTIME_DIR, "beardr", "approval");
  if (env.HOME) return path.join(env.HOME, ".local", "state", "beardr", "approval");
  return undefined;
}

export class ApprovalBroker {
  private readonly options: Required<Omit<BrokerOptions, "directory">> & { directory: string };
  private server: net.Server | undefined;
  private socketPath: string | undefined;
  private active: Active | undefined;
  private finished: string[] = [];
  private tail: Promise<unknown> | undefined;

  constructor(options: BrokerOptions) {
    this.options = {
      remoteWindowMs: DEFAULT_REMOTE_WINDOW_MS,
      now: Date.now,
      ...options,
    };
  }

  /** True when the socket is serving. Requests still work locally when it is not. */
  get listening(): boolean {
    return this.server?.listening === true;
  }

  get path(): string | undefined {
    return this.socketPath;
  }

  async start(): Promise<boolean> {
    if (this.listening) return true;
    const { directory, herdrSocket, paneId } = this.options;
    try {
      fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
      const stat = fs.lstatSync(directory);
      // Only the owner may be able to reach the socket, so a stranger's directory is not used.
      if (!stat.isDirectory() || stat.uid !== process.getuid?.() || (stat.mode & 0o077) !== 0) {
        return false;
      }
      const socketPath = path.join(directory, socketName(herdrSocket, paneId));
      if (!(await this.clearStale(socketPath))) return false;
      const server = net.createServer((socket) => this.serve(socket));
      await new Promise<void>((resolve, reject) => {
        server.once("error", reject);
        server.listen(socketPath, () => resolve());
      });
      server.on("error", () => {});
      fs.chmodSync(socketPath, 0o600);
      this.server = server;
      this.socketPath = socketPath;
      return true;
    } catch {
      return false;
    }
  }

  /** A leftover socket file is removed only when nothing answers on it. */
  private async clearStale(socketPath: string): Promise<boolean> {
    if (!fs.existsSync(socketPath)) return true;
    const alive = await new Promise<boolean>((resolve) => {
      const probe = net.createConnection(socketPath);
      probe.once("connect", () => {
        probe.destroy();
        resolve(true);
      });
      probe.once("error", () => resolve(false));
    });
    if (alive) return false;
    fs.unlinkSync(socketPath);
    return true;
  }

  async stop(): Promise<void> {
    this.active?.settle({ kind: "cancelled" });
    const server = this.server;
    const socketPath = this.socketPath;
    this.server = undefined;
    this.socketPath = undefined;
    if (server) await new Promise<void>((resolve) => server.close(() => resolve()));
    if (socketPath) fs.rmSync(socketPath, { force: true });
  }

  /** What the gateway may offer for approval right now, if anything. */
  pending(): Pending | undefined {
    const active = this.active;
    if (!active || this.options.now() >= active.expiresAt) return undefined;
    return { request_id: active.id, tool: active.tool, expires_at_ms: active.expiresAt };
  }

  /**
   * Raises a request and waits for its outcome. Requests are served one at a time; a queued
   * request is not offered to the gateway until it is the one on screen.
   */
  request(input: RequestInput): Promise<Outcome> {
    // An idle broker raises the request at once, so it is pending before the caller continues.
    const previous = this.tail;
    const next = previous ? previous.then(() => this.run(input)) : this.run(input);
    const tail: Promise<void> = next
      .then(() => undefined, () => undefined)
      .then(() => {
        if (this.tail === tail) this.tail = undefined;
      });
    this.tail = tail;
    return next;
  }

  private run(input: RequestInput): Promise<Outcome> {
    if (input.signal?.aborted) return Promise.resolve({ kind: "cancelled" });
    return new Promise<Outcome>((resolve) => {
      const id = randomBytes(16).toString("hex");
      const dialog = new AbortController();
      let done = false;
      const settle = (outcome: Outcome) => {
        if (done) return;
        done = true;
        if (this.active?.id === id) this.active = undefined;
        this.finished.push(id);
        if (this.finished.length > FINISHED_KEEP) this.finished.shift();
        input.signal?.removeEventListener("abort", onAbort);
        // Closes the local prompt when the answer came from elsewhere.
        dialog.abort();
        resolve(outcome);
      };
      const onAbort = () => settle({ kind: "cancelled" });
      // The request is registered before the prompt opens, so the blocked state the prompt
      // causes always finds a request the gateway can ask about.
      this.active = {
        id,
        tool: input.tool,
        expiresAt: this.options.now() + this.options.remoteWindowMs,
        settle,
      };
      input.signal?.addEventListener("abort", onAbort, { once: true });
      input
        .ask(dialog.signal)
        .then(
          (approved) => settle({ kind: approved ? "approved" : "denied", source: "local" }),
          () => settle({ kind: "denied", source: "local" }),
        );
    });
  }

  /** Applies a decision from the socket. Exposed for tests; the socket calls it. */
  decide(requestId: unknown, decision: unknown): { ok: true; result: "applied" } | { ok: false; error: "stale" | "invalid" } {
    if (decision !== "approve" && decision !== "deny") return { ok: false, error: "invalid" };
    const active = this.active;
    if (typeof requestId !== "string" || !active || active.id !== requestId) {
      return { ok: false, error: "stale" };
    }
    if (this.options.now() >= active.expiresAt) return { ok: false, error: "stale" };
    active.settle({ kind: decision === "approve" ? "approved" : "denied", source: "remote" });
    return { ok: true, result: "applied" };
  }

  private serve(socket: net.Socket): void {
    let buffer = "";
    let handled = false;
    socket.setTimeout(SOCKET_TIMEOUT_MS, () => socket.destroy());
    socket.on("error", () => socket.destroy());
    socket.on("data", (chunk) => {
      if (handled) return;
      buffer += chunk.toString("utf8");
      if (buffer.length > LINE_LIMIT) {
        handled = true;
        socket.destroy();
        return;
      }
      const end = buffer.indexOf("\n");
      if (end < 0) return;
      handled = true;
      socket.end(`${JSON.stringify(this.answer(buffer.slice(0, end)))}\n`);
    });
  }

  private answer(line: string): unknown {
    let message: any;
    try {
      message = JSON.parse(line);
    } catch {
      return { ok: false, error: "invalid" };
    }
    if (!message || message.v !== 1) return { ok: false, error: "invalid" };
    if (message.op === "pending") return { ok: true, pending: this.pending() ?? null };
    if (message.op === "decide") return this.decide(message.request_id, message.decision);
    return { ok: false, error: "invalid" };
  }
}
