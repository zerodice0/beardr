export interface NamedId {
  id: string;
  label: string;
}

export interface PaneInfo {
  /** Native IDs are only unique within a host. */
  paneId: string;
  terminalId: string;
  label: string;
  host: NamedId;
  workspace: NamedId;
  tab: NamedId;
  agent?: string;
}

export interface Stream {
  /** The iterator ends on detach and can reject on connection errors. */
  readonly output: AsyncIterable<{ data: Uint8Array; offset: number }>;
  close(): void;
}

export interface Transport {
  listPanes(): Promise<PaneInfo[]>;
  attach(hostId: string, terminalId: string, cols: number, rows: number,
    opts: { takeover?: boolean }): Stream;
  /** Raw input and viewport commands target the current attachment. */
  write(data: string): void;
  resize(cols: number, rows: number): void;
  ack(offset: number): void;
  sendKeys(hostId: string, paneId: string, keys: readonly string[]): Promise<void>;
  /** Read errors reject; a missing file resolves to null. */
  readKeybindings(hostId: string, path?: string): Promise<string | null>;
}
