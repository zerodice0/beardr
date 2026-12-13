import type { StreamEnd } from './transport.ts';
import { GatewayError, isAccessDenied } from './web-transport.ts';

export const reconnectBaseMs = 500;
export const reconnectMaxMs = 15000;

/** Exponential backoff for the nth attempt (1-based) with up to 25% added jitter. */
export function reconnectDelay(attempt: number, random = Math.random): number {
  const base = Math.min(reconnectMaxMs / 1.25, reconnectBaseMs * 2 ** Math.max(0, attempt - 1));
  return Math.round(base * (1 + 0.25 * random()));
}

const permanentCodes = /^(?:machine_|(?:attach_busy|pane_not_found|terminal_not_found|unknown_host|unauthenticated)$)/u;

/**
 * Only drops that may heal by themselves are retried. A takeover, a clean close,
 * a pty exit, a vanished pane and machine or busy errors need the user.
 */
export function isTransientEnd(reason: StreamEnd): boolean {
  switch (reason.kind) {
    case 'flow-control': return true;
    case 'error': {
      const { error } = reason;
      return !(error instanceof GatewayError && (isAccessDenied(error) || permanentCodes.test(error.code)));
    }
    default: return false;
  }
}
