import type { PanePreview, PreviewTarget } from './transport.ts';

export type PreviewRead = (target: PreviewTarget) => Promise<PanePreview>;

/** One row that wants a live preview. `visible` is asked on every scheduling decision. */
export interface PreviewWatch {
  target: PreviewTarget;
  visible(): boolean;
  /** The latest screen text, or undefined when the pane can no longer be read. */
  update(text: string | undefined): void;
}

export interface PreviewPoller {
  /** Returns a function that stops watching. */
  watch(watch: PreviewWatch): () => void;
  /** Call when visibility may have changed. */
  wake(): void;
}

const keyOf = (target: PreviewTarget) => JSON.stringify([target.hostId, target.paneId, target.terminalId]);

/**
 * Reads previews one at a time, for visible rows only, the longest-waiting row first.
 * Only `maxActive` rows are read at once so a long list cannot spend the gateway's request budget.
 */
export function createPreviewPoller(options: {
  read(): PreviewRead | undefined;
  intervalMs?: number;
  gapMs?: number;
  maxActive?: number;
  now?(): number;
  setTimer?(run: () => void, ms: number): unknown;
  clearTimer?(timer: unknown): void;
  /** False while the page is hidden. */
  active?(): boolean;
}): PreviewPoller {
  const interval = options.intervalMs ?? 3000;
  const gap = options.gapMs ?? 300;
  const maxActive = options.maxActive ?? 6;
  const now = options.now ?? (() => Date.now());
  const setTimer = options.setTimer ?? ((run, ms) => setTimeout(run, ms));
  const clearTimer = options.clearTimer ?? (timer => clearTimeout(timer as ReturnType<typeof setTimeout>));
  const active = options.active ?? (() => typeof document === 'undefined' || document.visibilityState === 'visible');
  type Entry = PreviewWatch & { nextAt: number; failures: number; key: string; stopped: boolean };
  const entries = new Set<Entry>();
  const cache = new Map<string, string>();
  let timer: unknown;
  let busy = false;

  function schedule(delay: number) {
    if (timer !== undefined) clearTimer(timer);
    timer = setTimer(() => { timer = undefined; void run(); }, Math.max(0, delay));
  }

  async function run() {
    if (busy) return;
    const read = options.read();
    if (!read) { cache.clear(); return; }
    if (!active()) return;
    const candidates = [...entries].filter(entry => entry.visible()).slice(0, maxActive);
    if (!candidates.length) return;
    const due = candidates.filter(entry => entry.nextAt <= now()).sort((a, b) => a.nextAt - b.nextAt)[0];
    if (!due) {
      schedule(Math.min(...candidates.map(entry => entry.nextAt)) - now());
      return;
    }
    busy = true;
    try {
      const { text } = await read(due.target);
      cache.delete(due.key);
      cache.set(due.key, text);
      if (cache.size > 64) cache.delete(cache.keys().next().value!);
      if (!due.stopped) due.update(text);
      due.failures = 0;
      due.nextAt = now() + interval;
    } catch (error) {
      due.failures++;
      const status = (error as { status?: number })?.status;
      cache.delete(due.key);
      if (status === 404 || status === 409) due.update(undefined);
      // Back off: a refused, busy or unreachable pane should not be hammered.
      due.nextAt = now() + Math.min(60_000, interval * 2 ** Math.min(due.failures, 5));
    } finally {
      busy = false;
      schedule(gap);
    }
  }

  return {
    watch(watch) {
      const entry: Entry = { ...watch, nextAt: 0, failures: 0, key: keyOf(watch.target), stopped: false };
      entries.add(entry);
      const known = cache.get(entry.key);
      if (known !== undefined) entry.update(known);
      if (timer === undefined && !busy) schedule(0);
      return () => { entry.stopped = true; entries.delete(entry); };
    },
    wake() { if (timer === undefined && !busy) schedule(0); },
  };
}

/** The last `lines` lines of a screen, for a row that has room for only a few. */
export function lastLines(text: string, lines: number): string {
  return text.split('\n').slice(-lines).join('\n');
}

export interface PreviewScope {
  /** A preview line inside `row` for `target`. Stops being read when the scope is cleared. */
  add(row: HTMLElement, target: PreviewTarget, lines: number): void;
  clear(): void;
}

/**
 * Previews of one list. Rows outside the viewport, in a closed dialog, in an inert region or in
 * a hidden page are not read. The text is set as text only and hidden from assistive technology,
 * because it changes on its own.
 */
export function createPreviewScope(poller: PreviewPoller, className = 'pane-preview'): PreviewScope {
  let stops: (() => void)[] = [];
  return {
    add(row, target, lines) {
      const node = document.createElement('span');
      node.className = className;
      node.hidden = true;
      node.setAttribute('aria-hidden', 'true');
      node.style.setProperty('--preview-lines', String(lines));
      row.append(node);
      let inView = false;
      const observer = new IntersectionObserver(items => {
        inView = items.at(-1)?.isIntersecting ?? false;
        if (inView) poller.wake();
      });
      observer.observe(row);
      const stop = poller.watch({
        target,
        visible: () => inView && node.isConnected && !node.closest('[inert]'),
        update(text) {
          const shown = text === undefined ? '' : lastLines(text, lines);
          node.textContent = shown;
          node.hidden = !shown;
        },
      });
      stops.push(() => { stop(); observer.disconnect(); });
    },
    clear() {
      for (const stop of stops) stop();
      stops = [];
    },
  };
}
