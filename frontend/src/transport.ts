import type { Chord } from './keys.ts';

export interface NamedId {
  id: string;
  label: string;
}

export type HostPlatform = 'linux' | 'macos' | 'wsl';
export interface HostInfo extends NamedId { platform: HostPlatform }
export interface HostStatus extends NamedId {
  platform: HostPlatform | null;
  status: 'local' | 'local_unavailable' | 'connecting' | 'connected' | 'unavailable' | 'auth_required'
    | 'host_key_error' | 'ssh_unsupported' | 'herdr_missing' | 'target_changed' | 'incompatible';
  stale: boolean;
  updatedAt: number | null;
}

/** A remote pane is selectable only when the latest machine lookup confirms its host. */
export function hostAllowsPane(hostId: string, hosts?: readonly HostStatus[]): boolean {
  if (!hosts) return hostId === 'local';
  const host = hosts.find(host => host.id === hostId);
  return !!host && !host.stale && (host.status === 'local' || host.status === 'connected');
}

/** herdr's agent lifecycle. Panes without an agent (herdr `unknown`) omit it. */
export type AgentStatus = 'working' | 'blocked' | 'done' | 'idle';

/** herdr's sidebar groups: number (when known) and label. */
export interface PaneGroup extends NamedId { number?: number }
export interface WorkspaceInfo extends PaneGroup {
  agentStatus?: AgentStatus;
  /** Repository name, not a checkout path or a host-specific repository key. */
  repoName?: string;
  /** Order in the host's workspace listing, independent of pane arrival order. */
  order?: number;
  worktree?: { repoKey: string; isLinkedWorktree: boolean; emptyParents?: WorkspaceInfo[] };
}

export interface PaneInfo {
  /** Native IDs are only unique within a host. */
  paneId: string;
  terminalId: string;
  /** herdr's display name. Label, summary and agent can come from pane output: render as text only. */
  label: string;
  /** Unclamped display title and current directory basename, when supplied for a terminal pane. */
  fullLabel?: string;
  cwdName?: string;
  host: HostInfo;
  workspace: WorkspaceInfo;
  tab: PaneGroup;
  agent?: string;
  agentName?: string;
  agentStatus?: AgentStatus;
  /** State change counter, comparable only within this host. */
  stateChangeSeq?: number;
  /** The agent's one-line summary for its current state. */
  summary?: string;
}

export type StreamEnd =
  | { kind: 'normal' }
  | { kind: 'takeover' }
  | { kind: 'flow-control'; code: 4008 }
  | { kind: 'pty-exit'; exitCode?: number }
  | { kind: 'error'; error: unknown };

export interface OutputChunk {
  data: Uint8Array;
  offset: number;
  /** Initial assignment only; a writer must still wait for inputReady. */
  snapshotRole?: 'writer' | 'observer';
}

export type TerminalWheel = { steps: number; column: number; row: number; modifiers: number };
export type TerminalScroll = TerminalWheel & { action: 'wheel' } | { action: 'bottom' | 'position' | 'pi-reply' }
  /** Moves the shared viewport. Writer only; the reply is the offset herdr settled on. */
  | { action: 'to'; offsetFromBottom: number };

export type OutputSearchRequest = { hostId: string; terminalId: string; query: string; source?: 'scrollback' | 'viewport' };
export type OutputMatch = { row: number; text: string; fromBottom?: number; offsetFromBottom?: number };
export type OutputSearchResult = {
  source: 'scrollback' | 'viewport';
  /** Newest first, at most 100. */
  matches: OutputMatch[];
  /** All matches in the searched rows, including those beyond the cap. */
  total: number;
  searchedRows: number;
  /** False when older output exists that herdr did not return. */
  complete: boolean;
  maxRows: number;
  scroll: { offsetFromBottom: number; maxOffsetFromBottom: number; viewportRows: number };
};

/** All operations address this exact attachment, never a replacement. */
export interface Stream {
  /** The socket closed before it could send a user-selected attach. */
  readonly pendingInitialFocus?: boolean;
  /** Ordered output with cumulative byte offsets. Ends after the final chunk; use ended for the reason. */
  readonly output: AsyncIterable<OutputChunk>;
  /** Resolves true on the first input-ready event, or false if the stream ends first. */
  readonly inputReady: Promise<boolean>;
  /** Resolves at disconnect (possibly before the consumer finishes rendering buffered output). */
  readonly ended: Promise<StreamEnd>;
  /**
   * All input methods share a FIFO. They reject before input-ready/after close;
   * unsent inputs are discarded on disconnect. On the web, completion means
   * herdr accepted the input into its pane queue, or the gateway finished the
   * local PTY write for an attach-only input. It is not a pane-delivery receipt.
   * A failed send does not stall the queue and must not be retried automatically.
   * On disconnect the Transport must reject any in-flight send so queued sends
   * can also settle.
   */
  write(data: string): Promise<void>;
  sendKeys(keys: readonly string[]): Promise<void>;
  /** Shares the input FIFO. Only position/bottom/pi-reply requests return an offset. */
  scroll?(request: TerminalScroll): Promise<number | undefined>;
  /** Local web panes only. Saves an image and inserts its path, without submitting. */
  attachImage?(file: File, onProgress?: (loaded: number, total: number) => void): Promise<{ usedFallback: boolean }>;
  resize(cols: number, rows: number): void;
  /** Focus the tab of this attachment without reopening the terminal. */
  focusPane?(): void;
  /** Acknowledge this stream's rendered output, not just received bytes. */
  ack(offset: number): void;
  /** Idempotent local detach; it does not overwrite a previously reported end reason. */
  close(): void;
}

export type CloseTarget = { kind: 'pane'; hostId: string; paneId: string; terminalId: string }
  | { kind: 'tab'; hostId: string; tabId: string; terminalIds: string[] };

export type HerdrCommand = { command: 'new-tab' }
  | { command: 'split'; direction: 'right' | 'down' }
  | { command: 'tab-step'; delta: -1 | 1 }
  | { command: 'pane-neighbor'; direction: 'left' | 'right' | 'up' | 'down' };
export type HerdrTarget = { hostId: string; workspaceId: string; paneId: string; terminalId: string };
export type HerdrResult = { pane: Omit<HerdrTarget, 'hostId'> & { tabId: string } }
  | { pane: null; reason: 'no_neighbor' | 'single_tab' };
export type HerdrAction = 'new-tab' | 'split-right' | 'split-down' | 'tab-prev' | 'tab-next'
  | 'pane-left' | 'pane-right' | 'pane-up' | 'pane-down' | 'goto';
export type HerdrKeys = {
  source: 'config' | 'defaults' | 'unavailable';
  prefix: Chord | null;
  commands: (Chord & { command: HerdrAction; prefix: boolean })[];
  unsupported: (Chord & { prefix: boolean })[];
};

/** A pane's current screen, read without attaching. */
export type PreviewTarget = { hostId: string; paneId: string; terminalId: string };
export type PanePreview = { text: string };

export type PaneCatalog = { panes: PaneInfo[]; hosts: HostStatus[] };

export interface Transport {
  supportsPiReply?: boolean;
  onHerdrNotFound?: () => Promise<void>;
  onAccessChanged?: () => void;
  onAccessDenied?: () => void;
  herdrCommand?(request: HerdrTarget & HerdrCommand): Promise<HerdrResult>;
  readHerdrKeys?(hostId: string): Promise<HerdrKeys>;
  /** Defined only when the gateway advertises pane-preview. Never attaches, takes input or resizes. */
  readPanePreview?(target: PreviewTarget): Promise<PanePreview>;
  readonly supportsGraphicsZlib?: boolean;
  readonly supportsGraphicsWindow?: boolean;
  /** Defined only when the gateway advertises pane-close. No attachment is needed. */
  closeTarget?(target: CloseTarget): Promise<void>;
  closePrograms?(target: CloseTarget): Promise<Record<string, string>>;
  /** Defined only when the gateway advertises output-search. Reads only; never scrolls or attaches. */
  searchOutput?(request: OutputSearchRequest, signal?: AbortSignal): Promise<OutputSearchResult>;
  listCatalog?(): Promise<PaneCatalog>;
  listPanes(): Promise<PaneInfo[]>;
  listHosts?(): Promise<HostStatus[]>;
  attach(hostId: string, terminalId: string, cols: number, rows: number,
    opts: { takeover?: boolean; focus?: false }): Stream;
  /** Read errors reject; a missing file resolves to null. */
  readKeybindings(hostId: string, path?: string): Promise<string | null>;
}

/** Use one instance per stream for every input route. */
export function orderedInput(canSend: () => boolean) {
  let tail = Promise.resolve();
  const blocked = () => new Error('이 연결로 아직 입력을 보낼 수 없거나 이미 연결이 끊겼습니다.');
  return <T>(send: () => T | Promise<T>): Promise<T> => {
    if (!canSend()) return Promise.reject(blocked());
    const next = tail.then(() => {
      if (!canSend()) throw blocked();
      return send();
    });
    tail = next.then(() => {}, () => {});
    return next;
  };
}
