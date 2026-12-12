/** Decodes terminal output frames of `/api/ws`, whether JSON text or negotiated binary. */
export type OutputFrame = { type: 'snapshot' | 'pty-data'; offset: number; data: string; role?: 'writer' | 'observer'; binary?: true };

/** Frame layout: `[u8 kind][u64 LE offset][raw bytes]`; kind 1/2 is a writer/observer snapshot, 3 is data. */
export function decodeBinaryOutput(payload: Buffer): OutputFrame {
  if (payload.length < 9) throw new Error('truncated binary output frame');
  const kind = payload[0];
  const offset = Number(payload.readBigUInt64LE(1));
  const data = payload.subarray(9).toString('base64');
  if (kind === 1 || kind === 2) return { type: 'snapshot', offset, data, role: kind === 1 ? 'writer' : 'observer', binary: true };
  if (kind === 3) return { type: 'pty-data', offset, data, binary: true };
  throw new Error(`unknown binary output kind ${kind}`);
}

/** Playwright reports text frames as strings and binary frames as buffers. */
export function decodeGatewayFrame<T = Record<string, unknown>>(payload: Buffer | string): T {
  return (typeof payload === 'string' ? JSON.parse(payload) : decodeBinaryOutput(payload)) as T;
}

/** Builds a negotiated binary output frame for a stub gateway. */
export function binaryOutputFrame(kind: 1 | 2 | 3, offset: number, bytes: Uint8Array = new Uint8Array()): Buffer {
  const frame = Buffer.alloc(9 + bytes.length);
  frame[0] = kind;
  frame.writeBigUInt64LE(BigInt(offset), 1);
  frame.set(bytes, 9);
  return frame;
}
