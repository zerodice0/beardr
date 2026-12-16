// beardr alert extension for OMP.
//
// Tells the beardr gateway when an AI provider stops working for this pane: a provider's login
// was disabled or recovered, a subagent was routed away from the model it was designated, or a
// retry fell back to another model. The extension only detects and forwards fixed-shape facts;
// duplicate suppression, aggregation and the notification itself belong to the gateway. See
// alert.ts for the delivery contract.
//
// Settings (environment variables, all set by the beardr install, none read from files):
//   BEARDR_GATEWAY_BIN  trusted absolute path of the gateway binary; unset = the extension does
//                       nothing at all (no handlers, no credential reads).
//   HERDR_SOCKET_PATH, HERDR_PANE_ID  herdr's own, as exported to every pane.
//   BEARDR_STATE_DIR etc.  passed through to the gateway binary untouched.

import type { ExtensionAPI, ExtensionContext } from "@oh-my-pi/pi-coding-agent";
import {
  type AlertSink,
  AlertSender,
  asRecord,
  destination,
  modelRef,
  parseModelRef,
  type SenderOptions,
} from "./alert.ts";
import { AuthWatcher } from "./auth.ts";

export interface RegisterOptions {
  env?: NodeJS.ProcessEnv;
  /** Replaces the gateway delivery (tests). With a sink the destination variables are not required. */
  sink?: AlertSink;
  sender?: SenderOptions;
  pollMs?: number;
  debounceMs?: number;
  now?: () => number;
}

export interface AlertHandle {
  /** Resolves once pending credential reads and deliveries have finished (tests). */
  idle(): Promise<void>;
}

const MAX_PENDING = 256;
const SPAWN_TTL_MS = 30 * 60_000;

function spawnKey(call: unknown, index: unknown, id: unknown): string | undefined {
  if (typeof call === "string" && Number.isInteger(index)) return `task:${call}:${index}`;
  if (typeof id === "string" && id) return `eval:${id}`;
}

export default function (pi: ExtensionAPI): void {
  register(pi);
}

export function register(pi: ExtensionAPI, options: RegisterOptions = {}): AlertHandle | undefined {
  const env = options.env ?? process.env;
  let sender: AlertSender | undefined;
  let sink = options.sink;
  if (!sink) {
    const dest = destination(env);
    if (!dest) return undefined;
    sender = new AlertSender(dest, env, options.sender);
    sink = (alert) => sender?.send(alert);
  }
  const emit: AlertSink = sink;
  const now = options.now ?? Date.now;
  const watcher = new AuthWatcher({ sink: emit, pollMs: options.pollMs, debounceMs: options.debounceMs, now });
  const pending = new Map<string, { provider: string; ref: string; pattern: string; expires: number }>();
  const direct = new Set<string>();

  // Both task and eval publish these executor frames on the parent session bus.
  // The fallback flag describes retries, not a spawn inheriting its parent's model.
  const offProgress = pi.events.on("task:subagent:progress", (data) => guard(() => {
    if (!pending.size) return;
    const frame = asRecord(data);
    const progress = asRecord(frame.progress);
    const key = spawnKey(frame.parentToolCallId, frame.index, progress.id);
    if (!key) return;
    const expected = pending.get(key);
    if (!expected) return;
    const actual = progress.resolvedModelIdentity ?? progress.resolvedModel;
    if (typeof actual !== "string" || !actual) return;
    pending.delete(key);
    if (expected.expires <= now() || progress.resolvedModelRoute || progress.resolvedModelIsFallback === true) return;
    // Another extension may intentionally override the patterns without a routing note.
    const override = Array.isArray(progress.modelOverride) ? progress.modelOverride[0] : progress.modelOverride;
    if (override !== undefined && override !== expected.pattern) return;
    const to = parseModelRef(actual);
    if (!to || to.ref === expected.ref) return;
    emit({ kind: "spawn", provider: expected.provider, from: expected.ref, to: to.ref });
  }));
  const offLifecycle = pi.events.on("task:subagent:lifecycle", (data) => {
    const frame = asRecord(data);
    if (frame.status === "started") return;
    const key = spawnKey(frame.parentToolCallId, frame.index, frame.id);
    if (key) pending.delete(key);
  });

  pi.on("session_start", (_event, ctx) => guard(() => watcher.start(ctx)));
  pi.on("session_shutdown", () => {
    watcher.stop();
    pending.clear();
    direct.clear();
    offProgress();
    offLifecycle();
  });
  pi.on("credential_disabled", (event, ctx) => guard(() => watcher.disabledEvent(ctx, event.provider)));

  pi.on("retry_fallback_applied", (event, ctx) =>
    guard(() => {
      const isLiteral = literalCheck(ctx);
      const from = parseModelRef(String(event.from), isLiteral);
      const to = parseModelRef(String(event.to), isLiteral);
      // The same model again (credential rotation, a routing pin) is a retry, not a fallback.
      if (!from || !to || from.ref === to.ref) return;
      emit({ kind: "retry", provider: from.provider, from: from.ref, to: to.ref });
    }),
  );

  pi.on("tool_call", (event) => {
    guard(() => {
      if (event.toolName !== "task") return;
      const input = asRecord(event.input);
      const chose = (value: unknown) => typeof value === "string" && value.trim() !== "";
      const root = chose(input.model);
      const markDirect = (index: number) => {
        direct.add(`task:${event.toolCallId}:${index}`);
        if (direct.size > MAX_PENDING) direct.delete(direct.values().next().value as string);
      };
      if (Array.isArray(input.tasks)) {
        input.tasks.forEach((item, index) => {
          if (root || chose(asRecord(item).model)) markDirect(index);
        });
      } else if (root) {
        markDirect(0);
      }
    });
  });

  pi.on("before_subagent_spawn", (event, ctx) => guard(() => {
    const key = spawnKey(event.parentToolCallId, event.itemIndex, event.spawnKey);
    if (!key) return;
    pending.delete(key);
    if (direct.delete(key) || (event.invocationKind === "eval" && !event.modelRole)) return;
    const pattern = event.patterns[0];
    if (!pattern) return;
    const designated = designatedModel(pattern, ctx);
    if (!designated) return;
    pending.set(key, { ...designated, pattern, expires: now() + SPAWN_TTL_MS });
    if (pending.size > MAX_PENDING) pending.delete(pending.keys().next().value as string);
  }));

  return {
    async idle() {
      await watcher.idle();
      await sender?.idle();
    },
  };
}

function guard(fn: () => void): void {
  try {
    fn();
  } catch {
    // An alert problem must never reach the agent.
  }
}

function literalCheck(ctx: ExtensionContext): (provider: string, id: string) => boolean {
  return (provider, id) => {
    try {
      return ctx.modelRegistry?.find(provider, id) !== undefined;
    } catch {
      return false;
    }
  };
}

/**
 * The model a pattern designates, even when its provider can no longer serve it: a
 * provider-qualified pattern names it directly; a bare id counts only when exactly one provider
 * in the catalog has it.
 */
function designatedModel(pattern: string, ctx: ExtensionContext): { provider: string; ref: string } | undefined {
  const qualified = parseModelRef(pattern, literalCheck(ctx));
  if (qualified) return { provider: qualified.provider, ref: qualified.ref };
  if (pattern.includes("/")) return undefined;
  const bare = parseModelRef(`p/${pattern}`)?.id;
  if (!bare) return undefined;
  try {
    const owners = (ctx.modelRegistry?.getAll("chat") ?? []).filter((model) => model.id === bare);
    const providers = new Set(owners.map((model) => model.provider));
    if (providers.size !== 1) return undefined;
    const ref = modelRef(owners[0].provider, owners[0].id);
    return ref ? { provider: owners[0].provider, ref } : undefined;
  } catch {
    return undefined;
  }
}
