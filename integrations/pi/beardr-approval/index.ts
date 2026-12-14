// beardr approval extension for pi.
//
// Asks for approval before the configured tools run and lets the beardr gateway answer the
// same request from an Android notification. The request is raised here, so only this
// process decides whether a decision still applies. See docs/approval.ko.md.
//
// Settings (environment variables):
//   BEARDR_APPROVAL_TOOLS     comma-separated tool names to ask about; unset or empty asks
//                             about nothing; "*" asks about every tool.
//   BEARDR_APPROVAL_HEADLESS  "allow" (default) lets gated tools run when pi has no terminal UI;
//                             "deny" blocks them. With TOOLS unset, "deny" still blocks bash
//                             when pi has no terminal UI (it never prompts); TOOLS set to an
//                             empty string disables the extension entirely.
//   BEARDR_APPROVAL_REMOTE    "0" keeps the prompt local and never opens the socket.
//   BEARDR_APPROVAL_DIR       socket directory; must match the gateway's.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { ApprovalBroker, defaultDirectory, reviewDetail } from "./broker.ts";

const PREVIEW_LIMIT = 600;
// herdr's pi integration listens for this event on pi.events. It keeps a count of active
// prompts and reports the pane as "blocked" while the count is above zero, which is the state
// the gateway turns into a notification. The label stays generic: what the prompt asks about is
// not copied into the pane state.
const BLOCKED_EVENT = "herdr:blocked";
const BLOCKED_LABEL = "Approval needed";

function gatedTools(env: NodeJS.ProcessEnv): "all" | Set<string> {
  const raw = env.BEARDR_APPROVAL_TOOLS ?? "";
  const names = raw.split(",").map((name) => name.trim()).filter(Boolean);
  return names.includes("*") ? "all" : new Set(names);
}

function preview(input: unknown): string {
  let text: string;
  try {
    const command = (input as { command?: unknown })?.command;
    text = typeof command === "string" ? command : JSON.stringify(input);
  } catch {
    text = String(input);
  }
  return text.length > PREVIEW_LIMIT ? `${text.slice(0, PREVIEW_LIMIT)}…` : text;
}

export default function (pi: ExtensionAPI) {
  // Marks the pane as blocked until the returned function runs. The function is idempotent, so
  // each active:true is matched by exactly one active:false, however the prompt ends.
  const markBlocked = (): (() => void) => {
    const emit = (active: boolean) => {
      try {
        pi.events?.emit(BLOCKED_EVENT, active ? { active, label: BLOCKED_LABEL } : { active });
      } catch {
        // A failing listener must not change the approval outcome.
      }
    };
    let open = true;
    emit(true);
    return () => {
      if (!open) return;
      open = false;
      emit(false);
    };
  };

  const env = process.env;
  const gated = gatedTools(env);
  const denyHeadless = env.BEARDR_APPROVAL_HEADLESS === "deny";
  // Unset TOOLS used to mean bash. Keep only the non-interactive block for a deployment that
  // asked for it with HEADLESS=deny; nothing is ever prompted for bash by default.
  const headlessBashDeny = env.BEARDR_APPROVAL_TOOLS === undefined && denyHeadless;
  const prompts = gated === "all" || gated.size > 0;
  if (!prompts && !headlessBashDeny) return;
  const herdrSocket = env.HERDR_SOCKET_PATH;
  const paneId = env.HERDR_PANE_ID;
  const directory = defaultDirectory(env);
  const remote = env.BEARDR_APPROVAL_REMOTE !== "0" && env.HERDR_ENV === "1" && !!herdrSocket && !!paneId && !!directory;
  let broker: ApprovalBroker | undefined;

  const ensureBroker = async () => {
    if (!broker) {
      broker = new ApprovalBroker({ directory: directory ?? "", herdrSocket: herdrSocket ?? "", paneId: paneId ?? "" });
    }
    if (remote) await broker.start();
    return broker;
  };

  pi.on("session_start", async (_event, ctx) => {
    // Only the interactive root session answers for the pane. Headless children share its
    // HERDR_PANE_ID and must not take its socket.
    if (ctx.mode === "tui" && remote && prompts) await ensureBroker();
  });

  pi.on("session_shutdown", async () => {
    const current = broker;
    broker = undefined;
    await current?.stop();
  });

  pi.on("tool_call", async (event, ctx) => {
    const listed = gated === "all" || gated.has(event.toolName);
    if (ctx.mode !== "tui" && !listed && headlessBashDeny && event.toolName === "bash") {
      return { block: true, reason: "Blocked: approval needs an interactive session" };
    }
    if (!listed) return undefined;
    if (ctx.mode !== "tui") {
      return denyHeadless
        ? { block: true, reason: "Blocked: approval needs an interactive session" }
        : undefined;
    }
    const current = await ensureBroker();
    const outcome = await current.request({
      tool: event.toolName,
      // The remote copy is the exact content; the 600-character preview above is local only.
      detail: reviewDetail(event.toolName, event.input),
      signal: ctx.signal,
      // Blocked is reported only while this confirm call is pending. The broker runs one
      // request at a time and aborts the signal on a remote decision, cancel or shutdown;
      // the dialog then settles and the finally below clears the state. Queued requests have
      // not reached this function yet, so they never add to the count.
      ask: async (signal) => {
        const release = markBlocked();
        try {
          return await ctx.ui.confirm(`Allow ${event.toolName}?`, preview(event.input), { signal });
        } finally {
          release();
        }
      },
    });
    if (outcome.kind === "approved") return undefined;
    if (outcome.kind === "cancelled") return { block: true, reason: "Approval was cancelled" };
    return {
      block: true,
      reason: outcome.source === "remote" ? "Denied from the beardr app" : "Denied by user",
    };
  });
}
