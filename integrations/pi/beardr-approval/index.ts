// beardr approval extension for pi.
//
// Asks for approval before the configured tools run and lets the beardr gateway answer the
// same request from an Android notification. The request is raised here, so only this
// process decides whether a decision still applies. See docs/approval.ko.md.
//
// Settings (environment variables):
//   BEARDR_APPROVAL_TOOLS     comma-separated tool names to ask about; default "bash";
//                             "*" asks about every tool; empty disables the extension.
//   BEARDR_APPROVAL_HEADLESS  "allow" (default) lets gated tools run when pi has no terminal UI;
//                             "deny" blocks them.
//   BEARDR_APPROVAL_REMOTE    "0" keeps the prompt local and never opens the socket.
//   BEARDR_APPROVAL_DIR       socket directory; must match the gateway's.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { ApprovalBroker, defaultDirectory } from "./broker.ts";

const PREVIEW_LIMIT = 600;

function gatedTools(env: NodeJS.ProcessEnv): "all" | Set<string> {
  const raw = env.BEARDR_APPROVAL_TOOLS ?? "bash";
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
  const env = process.env;
  const gated = gatedTools(env);
  if (gated !== "all" && gated.size === 0) return;
  const denyHeadless = env.BEARDR_APPROVAL_HEADLESS === "deny";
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
    if (ctx.mode === "tui" && remote) await ensureBroker();
  });

  pi.on("session_shutdown", async () => {
    const current = broker;
    broker = undefined;
    await current?.stop();
  });

  pi.on("tool_call", async (event, ctx) => {
    if (gated !== "all" && !gated.has(event.toolName)) return undefined;
    if (ctx.mode !== "tui") {
      return denyHeadless
        ? { block: true, reason: "Blocked: approval needs an interactive session" }
        : undefined;
    }
    const current = await ensureBroker();
    const outcome = await current.request({
      tool: event.toolName,
      signal: ctx.signal,
      ask: (signal) =>
        ctx.ui.confirm(`Allow ${event.toolName}?`, preview(event.input), { signal }),
    });
    if (outcome.kind === "approved") return undefined;
    if (outcome.kind === "cancelled") return { block: true, reason: "Approval was cancelled" };
    return {
      block: true,
      reason: outcome.source === "remote" ? "Denied from the beardr app" : "Denied by user",
    };
  });
}
