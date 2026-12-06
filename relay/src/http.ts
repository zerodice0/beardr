export class BodyError extends Error {
  constructor(readonly kind: "too_large" | "invalid_json") {
    super(kind);
  }
}

type Message = Pick<Request, "body" | "headers">;

export async function boundedJson(message: Message, limit: number): Promise<Record<string, unknown>> {
  if (Number(message.headers.get("Content-Length")) > limit) {
    await message.body?.cancel();
    throw new BodyError("too_large");
  }
  if (!message.body) throw new BodyError("invalid_json");
  const reader = message.body.getReader();
  const buffer = new Uint8Array(limit);
  let length = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (length + value.byteLength > limit) {
        await reader.cancel();
        throw new BodyError("too_large");
      }
      buffer.set(value, length);
      length += value.byteLength;
    }
    const parsed: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(buffer.subarray(0, length)));
    if (!isObject(parsed)) throw new BodyError("invalid_json");
    return parsed;
  } catch (error) {
    if (error instanceof BodyError) throw error;
    throw new BodyError("invalid_json");
  } finally {
    reader.releaseLock();
  }
}

export function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

export function json(body: unknown, status: number, headers?: Record<string, string>): Response {
  return Response.json(body, { status, headers: { ...headers, "Cache-Control": "no-store" } });
}

export function error(status: number, code: string, headers?: Record<string, string>): Response {
  return json({ error: code }, status, headers);
}
