export const MIN_FONT_SIZE = 10;
export const MAX_FONT_SIZE = 26;
export const DEFAULT_FONT_SIZE = 15;
const STORAGE_KEY = 'beardr.terminal.v1';

type TerminalPreferences = { fontSize: number; keybarCollapsed: boolean; herdrShortcuts: boolean };

export function clampFontSize(size: number): number {
  if (!Number.isFinite(size)) return DEFAULT_FONT_SIZE;
  return Math.max(MIN_FONT_SIZE, Math.min(MAX_FONT_SIZE, Math.round(size)));
}

export function loadTerminalPreferences(storage?: Pick<Storage, 'getItem'>): TerminalPreferences {
  const defaults = { fontSize: DEFAULT_FONT_SIZE, keybarCollapsed: false, herdrShortcuts: false };
  try {
    const raw = storage?.getItem(STORAGE_KEY);
    const value: unknown = raw ? JSON.parse(raw) : null;
    if (!value || typeof value !== 'object') return defaults;
    return {
      fontSize: 'fontSize' in value && typeof value.fontSize === 'number' ? clampFontSize(value.fontSize) : defaults.fontSize,
      herdrShortcuts: 'herdrShortcuts' in value && value.herdrShortcuts === true,
      keybarCollapsed: 'keybarCollapsed' in value && value.keybarCollapsed === true,
    };
  } catch { return defaults; }
}

export function saveTerminalPreferences(storage: Pick<Storage, 'setItem'> | undefined, preferences: TerminalPreferences) {
  try { storage?.setItem(STORAGE_KEY, JSON.stringify(preferences)); } catch { /* Keep changes in memory. */ }
}
