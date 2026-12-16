// Credential health of the providers this OMP session can use.
//
// Only real changes are reported: a provider gaining a disabled login (`disabled`) and a provider
// that has an active login and no disabled one again (`recovered`, including the first time it
// is observed, which the gateway ignores unless it knew a failure). OMP raises no event when a
// login is restored or when another session changes the shared credential store, so the
// extension reads the credential store itself: on OMP's generation notification, after an
// occasional re-poll that adopts changes other sessions wrote, and when `credential_disabled`
// arrives. Credential details (accounts, causes, ids) never leave this file.

import { type AlertSink, asRecord, isPart } from "./alert.ts";

/** The slice of `ctx` the watcher reads. */
export interface WatcherContext {
  agent?: { kind?: string };
  modelRegistry?: { authStorage?: unknown };
}

interface CredentialStore {
  list(provider?: string): unknown;
  listDisabled(provider?: string): unknown;
  onGeneration?(listener: (generation: number) => void): unknown;
  poll?(): unknown;
}

export interface AuthWatcherOptions {
  sink: AlertSink;
  /** Re-poll interval for changes other sessions made; 0 disables polling. Default 60 s. */
  pollMs?: number;
  /** Coalescing delay after a change notification. Default 500 ms. */
  debounceMs?: number;
  /** How long an event-reported disable may be missing from the store before it counts as gone. */
  confirmMs?: number;
  now?: () => number;
}

// A timestamp marks an event the credential store has not confirmed yet.
type ProviderState = "healthy" | "disabled" | number;

interface Identity {
  email?: string;
  accountId?: string;
  orgId?: string;
}

const NOT_ACTIONABLE_CAUSE = /^(replaced by|deleted by user)/i;

function text(value: unknown): string | undefined {
  return typeof value === "string" && value ? value.toLowerCase() : undefined;
}

function identityOf(record: unknown): Identity {
  const source = asRecord(record);
  return { email: text(source.email), accountId: text(source.accountId), orgId: text(source.orgId) };
}

// A login is not a failure when an active one of the same account exists (it was re-added).
function replaced(summary: Identity, active: Identity[]): boolean {
  return active.some(
    (account) =>
      (summary.email !== undefined && summary.email === account.email) ||
      (summary.accountId !== undefined && summary.accountId === account.accountId) ||
      (summary.orgId !== undefined && summary.orgId === account.orgId),
  );
}

export class AuthWatcher {
  readonly #sink: AlertSink;
  readonly #pollMs: number;
  readonly #debounceMs: number;
  readonly #confirmMs: number;
  readonly #now: () => number;
  readonly #states = new Map<string, ProviderState>();
  #store: CredentialStore | undefined;
  #active = false;
  #unsubscribe: (() => void) | undefined;
  #interval: ReturnType<typeof setInterval> | undefined;
  #debounce: ReturnType<typeof setTimeout> | undefined;
  #running: Promise<void> | undefined;
  #dirty = false;

  constructor(options: AuthWatcherOptions) {
    this.#sink = options.sink;
    this.#pollMs = options.pollMs ?? 60_000;
    this.#debounceMs = options.debounceMs ?? 500;
    this.#confirmMs = options.confirmMs ?? 60_000;
    this.#now = options.now ?? Date.now;
  }

  /** Starts watching for a top-level session; later calls only trigger another read. */
  start(ctx: WatcherContext): void {
    if (ctx.agent?.kind !== "main") return;
    if (this.#active) return this.#schedule();
    const credentials = asRecord(asRecord(ctx.modelRegistry?.authStorage).credentials);
    if (typeof credentials.list !== "function" || typeof credentials.listDisabled !== "function") return;
    // Both methods exist; the optional ones are probed where they are called.
    const store = credentials as unknown as CredentialStore;
    this.#store = store;
    this.#active = true;
    try {
      const off = store.onGeneration?.(() => this.#schedule());
      if (typeof off === "function") this.#unsubscribe = off as () => void;
    } catch {
      // Polling below still covers changes.
    }
    if (this.#pollMs > 0) {
      this.#interval = setInterval(() => void this.#pollOnce(), this.#pollMs);
      this.#interval.unref?.();
    }
    this.#kick();
  }

  stop(): void {
    this.#active = false;
    clearInterval(this.#interval);
    clearTimeout(this.#debounce);
    this.#interval = undefined;
    this.#debounce = undefined;
    try {
      this.#unsubscribe?.();
    } catch {
      // already gone
    }
    this.#unsubscribe = undefined;
    this.#store = undefined;
    this.#states.clear();
  }

  disabledEvent(ctx: WatcherContext, provider: unknown): void {
    if (ctx.agent?.kind !== "main" || !isPart(provider)) return;
    const previous = this.#states.get(provider);
    if (previous === undefined || previous === "healthy") {
      this.#states.set(provider, this.#now());
      this.#sink({ kind: "disabled", provider });
    }
    this.start(ctx);
  }

  /** Waits until pending reads have run (tests). */
  async idle(): Promise<void> {
    for (;;) {
      if (this.#debounce !== undefined) {
        clearTimeout(this.#debounce);
        this.#debounce = undefined;
        this.#kick();
      }
      if (!this.#running) return;
      await this.#running;
    }
  }

  #schedule(): void {
    if (!this.#active || this.#debounce !== undefined) return;
    this.#debounce = setTimeout(() => {
      this.#debounce = undefined;
      this.#kick();
    }, this.#debounceMs);
    this.#debounce.unref?.();
  }

  async #pollOnce(): Promise<void> {
    try {
      // Adopts logins other sessions wrote; a change also fires the generation listener.
      await this.#store?.poll?.();
    } catch {
      // The read below still reflects what is stored.
    }
    this.#schedule();
  }

  #kick(): void {
    if (!this.#active) return;
    if (this.#running) {
      this.#dirty = true;
      return;
    }
    this.#running = (async () => {
      try {
        do {
          this.#dirty = false;
          await this.#reconcile();
        } while (this.#dirty && this.#active);
      } finally {
        this.#running = undefined;
      }
    })();
  }

  async #reconcile(): Promise<void> {
    const store = this.#store;
    if (!store) return;
    let listed: unknown;
    let disabled: unknown;
    try {
      listed = await store.list();
      disabled = await store.listDisabled();
    } catch {
      return;
    }
    if (store !== this.#store || !Array.isArray(listed) || !Array.isArray(disabled)) return;

    const active = new Set<string>();
    const identities = new Map<string, Identity[]>();
    for (const entry of listed) {
      const row = asRecord(entry);
      const provider = row.provider;
      if (!isPart(provider)) continue;
      active.add(provider);
      const credential = asRecord(row.credential);
      if (credential.type === "oauth") {
        const list = identities.get(provider) ?? [];
        list.push(identityOf(credential));
        identities.set(provider, list);
      }
    }
    const faults = new Set<string>();
    for (const entry of disabled) {
      const summary = asRecord(entry);
      const provider = summary.provider;
      if (!isPart(provider) || summary.type !== "oauth") continue;
      if (typeof summary.cause === "string" && NOT_ACTIONABLE_CAUSE.test(summary.cause)) continue;
      if (replaced(identityOf(summary), identities.get(provider) ?? [])) continue;
      faults.add(provider);
    }

    for (const provider of faults) {
      const previous = this.#states.get(provider);
      if (previous === undefined || previous === "healthy") this.#sink({ kind: "disabled", provider });
      this.#states.set(provider, "disabled");
    }
    for (const provider of active) {
      const previous = this.#states.get(provider);
      if (faults.has(provider) || previous === "healthy") continue;
      if (typeof previous === "number" && this.#now() - previous < this.#confirmMs) continue;
      this.#states.set(provider, "healthy");
      this.#sink({ kind: "recovered", provider });
    }
  }
}
