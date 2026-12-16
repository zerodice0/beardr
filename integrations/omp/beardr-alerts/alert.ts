// Alert payloads and delivery for the beardr OMP extension.
//
// Delivery contract (fixed by the gateway): the trusted absolute binary BEARDR_GATEWAY_BIN is run
// with exactly one argument, `omp-alert`, and gets a single JSON line (at most 350 bytes) on
// stdin. The binary forwards it over the same-UID ctl.sock; this file never opens that socket.
// Nothing but the fixed fields below is ever put on the wire or logged: no account, token,
// prompt, path or error text.

import { type ChildProcess, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";

export type AlertKind = "disabled" | "recovered" | "spawn" | "retry";

export interface AlertInput {
  kind: AlertKind;
  /** Provider code of the failing, or originally designated, model. */
  provider: string;
  /** `provider/model`, for spawn and retry only. */
  from?: string;
  to?: string;
}

export type AlertSink = (alert: AlertInput) => void;

export const MAX_PAYLOAD_BYTES = 350;

// Provider codes and each half of a `provider/model` identifier.
const PART = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,47}$/;
const HERDR_ID = /^[a-zA-Z0-9][a-zA-Z0-9._:-]{0,63}$/;
const KINDS: Record<string, true> = { disabled: true, recovered: true, spawn: true, retry: true };

export type Loose = Record<string, unknown>;

// Event payloads and credential store rows are objects of a shape this extension does not own;
// read them as loose records and validate each field before use.
export function asRecord(value: unknown): Loose {
  return typeof value === "object" && value !== null ? (value as Loose) : {};
}

export function isPart(value: unknown): value is string {
  return typeof value === "string" && PART.test(value);
}

/** `provider/id` when both halves are valid identifiers. */
export function modelRef(provider: unknown, id: unknown): string | undefined {
  return isPart(provider) && isPart(id) ? `${provider}/${id}` : undefined;
}

// Suffix tokens a configured selector may carry after the model id: thinking levels and speeds.
const SUFFIX_TOKENS: Record<string, true> = {
  auto: true, inherit: true, off: true, minimal: true, low: true, medium: true, high: true, xhigh: true,
  max: true, persistent: true, fast: true, ultrafast: true, slow: true, std: true,
};
// `@<upstream>` provider routing (OpenRouter-style pin), as omp's selector grammar defines it.
const ROUTING_SLUG = /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\/[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)*$/i;

/**
 * Reduces a configured selector (`provider/model[@upstream][:level][:speed]`) to the exact
 * `provider/model`. `isLiteral` reports ids the registry really has; a literal id is never
 * trimmed, so an id that legitimately contains `@` or ends in a level-shaped segment is kept
 * (and then rejected unless it is a valid identifier). Returns undefined when the selector is not
 * provider-qualified or either half is not a valid identifier.
 */
export function parseModelRef(
  selector: string,
  isLiteral?: (provider: string, id: string) => boolean,
): { provider: string; id: string; ref: string } | undefined {
  const text = selector.trim();
  const slash = text.indexOf("/");
  if (slash <= 0) return undefined;
  const provider = text.slice(0, slash);
  let id = text.slice(slash + 1);
  for (let step = 0; step < 6; step++) {
    if (isLiteral?.(provider, id)) break;
    const colon = id.lastIndexOf(":");
    if (colon > 0 && Object.hasOwn(SUFFIX_TOKENS, id.slice(colon + 1).toLowerCase())) {
      id = id.slice(0, colon);
      continue;
    }
    const at = id.lastIndexOf("@");
    if (at > 0 && ROUTING_SLUG.test(id.slice(at + 1))) {
      id = id.slice(0, at);
      continue;
    }
    break;
  }
  const ref = modelRef(provider, id);
  return ref ? { provider, id, ref } : undefined;
}

/** Whether an alert is well-formed on its own; the sender adds id, pane and terminal. */
export function validAlert(alert: AlertInput): boolean {
  if (!Object.hasOwn(KINDS, alert.kind) || !isPart(alert.provider)) return false;
  if (alert.kind === "spawn" || alert.kind === "retry") {
    const from = alert.from === undefined ? undefined : parseExact(alert.from);
    const to = alert.to === undefined ? undefined : parseExact(alert.to);
    return from !== undefined && to !== undefined && from.provider === alert.provider && alert.from !== alert.to;
  }
  return true;
}

function parseExact(ref: string): { provider: string; id: string } | undefined {
  const slash = ref.indexOf("/");
  if (slash <= 0) return undefined;
  const provider = ref.slice(0, slash);
  const id = ref.slice(slash + 1);
  return isPart(provider) && isPart(id) ? { provider, id } : undefined;
}

export function newAlertId(): string {
  return randomBytes(16).toString("hex");
}

/** The single stdin line (without LF), or undefined when the alert cannot be sent as specified. */
export function encodeAlert(id: string, pane: string, terminal: string, alert: AlertInput): string | undefined {
  if (!/^[0-9a-f]{32}$/.test(id) || !HERDR_ID.test(pane) || !HERDR_ID.test(terminal) || !validAlert(alert)) {
    return undefined;
  }
  const body: Record<string, string> = { id, pane, terminal, kind: alert.kind, provider: alert.provider };
  if (alert.kind === "spawn" || alert.kind === "retry") {
    body.from = alert.from as string;
    body.to = alert.to as string;
  }
  const line = JSON.stringify(body);
  return Buffer.byteLength(line, "utf8") <= MAX_PAYLOAD_BYTES ? line : undefined;
}

export interface Destination {
  bin: string;
  socket: string;
  pane: string;
}

/**
 * The gateway binary and herdr pane alerts go to, or undefined for a session with no
 * destination. Such a session does no alert work at all.
 */
export function destination(env: NodeJS.ProcessEnv): Destination | undefined {
  const bin = env.BEARDR_GATEWAY_BIN;
  const socket = env.HERDR_SOCKET_PATH;
  const pane = env.HERDR_PANE_ID;
  if (!bin || !socket || !pane) return undefined;
  if (!path.isAbsolute(bin) || !path.isAbsolute(socket) || !HERDR_ID.test(pane)) return undefined;
  return { bin, socket, pane };
}

const GATEWAY_ENV = [
  "HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "HERDR_PLUGIN_CONFIG_DIR", "HERDR_PLUGIN_STATE_DIR",
  "HERDR_SOCKET_PATH", "HERDR_PANE_ID", "BEARDR_STATE_DIR",
];

export function gatewayEnv(env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const out: NodeJS.ProcessEnv = {};
  for (const key of GATEWAY_ENV) if (env[key] !== undefined) out[key] = env[key];
  return out;
}

const HERDR_REPLY_LIMIT = 1 << 20;

/**
 * herdr `pane.get` (read-only) for the pane's terminal id. herdr answers one JSON line per
 * connection; the request goes out as soon as the socket connects.
 */
export function queryTerminal(socketPath: string, pane: string, timeoutMs: number): Promise<string | undefined> {
  const { promise, resolve } = Promise.withResolvers<string | undefined>();
  let settled = false;
  const chunks: Buffer[] = [];
  let size = 0;
  const socket = net.createConnection(socketPath);
  const timer = setTimeout(() => finish(undefined), timeoutMs);
  timer.unref?.();
  function finish(value: string | undefined): void {
    if (settled) return;
    settled = true;
    clearTimeout(timer);
    socket.destroy();
    resolve(value);
  }
  socket.on("connect", () => {
    socket.write(`${JSON.stringify({ id: "beardr-omp-alert", method: "pane.get", params: { pane_id: pane } })}\n`);
  });
  socket.on("data", (chunk: Buffer) => {
    const newline = chunk.indexOf(0x0a);
    const part = newline < 0 ? chunk : chunk.subarray(0, newline);
    size += part.length;
    if (size > HERDR_REPLY_LIMIT) return finish(undefined);
    chunks.push(part);
    if (newline < 0) return;
    try {
      const reply = JSON.parse(Buffer.concat(chunks, size).toString("utf8"));
      if (reply?.id !== "beardr-omp-alert" || reply.error || reply.result?.pane?.pane_id !== pane) return finish(undefined);
      const terminal = reply.result.pane.terminal_id;
      finish(typeof terminal === "string" && HERDR_ID.test(terminal) ? terminal : undefined);
    } catch {
      finish(undefined);
    }
  });
  socket.on("error", () => finish(undefined));
  socket.on("close", () => finish(undefined));
  return promise;
}

function run(bin: string, line: string, env: NodeJS.ProcessEnv, timeoutMs: number): Promise<void> {
  const { promise, resolve } = Promise.withResolvers<void>();
  const timer = setTimeout(() => {
    try {
      child?.kill("SIGKILL");
    } catch {
      // already gone
    }
    resolve();
  }, timeoutMs);
  timer.unref?.();
  const settle = () => {
    clearTimeout(timer);
    resolve();
  };
  let child: ChildProcess | undefined;
  try {
    child = spawn(bin, ["omp-alert"], { stdio: ["pipe", "ignore", "ignore"], env: gatewayEnv(env), windowsHide: true });
  } catch {
    settle();
    return promise;
  }
  child.once("error", settle);
  child.once("close", settle);
  child.stdin?.on("error", () => {});
  child.stdin?.end(`${line}\n`);
  return promise;
}

export interface SenderOptions {
  /** Terminal lookups that fail are not retried for this long. */
  failureBackoffMs?: number;
  /** A resolved terminal id is reused for this long. */
  terminalTtlMs?: number;
  lookupTimeoutMs?: number;
  runTimeoutMs?: number;
  maxQueue?: number;
  now?: () => number;
}

/**
 * Serial, bounded, best-effort delivery: alerts that cannot be delivered are dropped, never
 * retried forever, and nothing here can throw into the caller or block the agent.
 */
export class AlertSender {
  readonly #dest: Destination;
  readonly #env: NodeJS.ProcessEnv;
  readonly #opts: Required<SenderOptions>;
  readonly #queue: AlertInput[] = [];
  #running: Promise<void> | undefined;
  #terminal: { value: string; at: number } | undefined;
  #failedAt: number | undefined;

  constructor(dest: Destination, env: NodeJS.ProcessEnv, options: SenderOptions = {}) {
    this.#dest = dest;
    this.#env = env;
    this.#opts = {
      failureBackoffMs: options.failureBackoffMs ?? 15_000,
      terminalTtlMs: options.terminalTtlMs ?? 60_000,
      lookupTimeoutMs: options.lookupTimeoutMs ?? 2_000,
      runTimeoutMs: options.runTimeoutMs ?? 5_000,
      maxQueue: options.maxQueue ?? 16,
      now: options.now ?? Date.now,
    };
  }

  send(alert: AlertInput): void {
    if (!validAlert(alert) || this.#queue.length >= this.#opts.maxQueue) return;
    this.#queue.push({ kind: alert.kind, provider: alert.provider, from: alert.from, to: alert.to });
    this.#running ??= this.#drain();
  }

  /** Resolves once everything queued so far has been delivered or dropped. */
  idle(): Promise<void> {
    return this.#running ?? Promise.resolve();
  }

  async #drain(): Promise<void> {
    try {
      for (let alert = this.#queue.shift(); alert; alert = this.#queue.shift()) {
        try {
          await this.#deliver(alert);
        } catch {
          // best effort
        }
      }
    } finally {
      this.#running = undefined;
    }
  }

  async #deliver(alert: AlertInput): Promise<void> {
    const terminal = await this.#resolveTerminal();
    if (!terminal) return;
    const line = encodeAlert(newAlertId(), this.#dest.pane, terminal, alert);
    if (!line || !executable(this.#dest.bin)) return;
    await run(this.#dest.bin, line, this.#env, this.#opts.runTimeoutMs);
  }

  async #resolveTerminal(): Promise<string | undefined> {
    const now = this.#opts.now();
    if (this.#terminal && now - this.#terminal.at < this.#opts.terminalTtlMs) return this.#terminal.value;
    if (this.#failedAt !== undefined && now - this.#failedAt < this.#opts.failureBackoffMs) return undefined;
    const value = await queryTerminal(this.#dest.socket, this.#dest.pane, this.#opts.lookupTimeoutMs);
    if (value === undefined) {
      this.#failedAt = now;
      return undefined;
    }
    this.#failedAt = undefined;
    this.#terminal = { value, at: now };
    return value;
  }
}

function executable(file: string): boolean {
  try {
    if (!fs.statSync(file).isFile()) return false;
    fs.accessSync(file, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}
