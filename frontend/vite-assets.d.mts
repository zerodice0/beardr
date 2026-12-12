export interface BuildPlugin {
  name: string;
  transform?(code: string, id: string): { code: string; map: null } | null;
  generateBundle?(this: { error(message: string): never }, options: unknown, bundle: Record<string, unknown>): void;
  writeBundle?(options: { dir?: string }): void;
}
export function dedupeGhosttyWasm(): BuildPlugin;
export function precompressAssets(): BuildPlugin;
export function compressBuffer(source: Uint8Array): { br: Buffer; gz: Buffer };
