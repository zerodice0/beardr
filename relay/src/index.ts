import { hashCapability, hex, isBase64url, protectToken, recoverToken } from "./encoding";
import { deliverFcm } from "./fcm";
import { BodyError, boundedJson, error, json } from "./http";

const bodyLimit = 8192;
const ciphertextLimit = 4000;
const perMinute = 10;
const windowMs = 60_000;

class StorageError extends Error {}

async function database<T>(query: () => Promise<T>): Promise<T> {
  try {
    return await query();
  } catch {
    throw new StorageError();
  }
}

function bearer(request: Request): string | undefined {
  const match = /^([a-zA-Z]+) ([0-9a-f]{64})$/.exec(request.headers.get("Authorization") ?? "");
  if (match?.[1].toLowerCase() === "bearer") return match[2];
}

function unauthorized(): Response {
  return error(401, "invalid_token", { "WWW-Authenticate": "Bearer" });
}

function empty(): Response {
  return new Response(null, { status: 204, headers: { "Cache-Control": "no-store" } });
}

async function body(request: Request): Promise<Record<string, unknown> | Response> {
  if (request.headers.get("Content-Type")?.split(";")[0].trim().toLowerCase() !== "application/json") {
    return error(415, "unsupported_media_type");
  }
  return boundedJson(request, bodyLimit);
}

async function saveRegistration(request: Request, env: Env, manageToken?: string): Promise<Response> {
  const input = await body(request);
  if (input instanceof Response) return input;
  const fcmToken = input.fcm_token;
  // FCM defines the registration token as opaque; do not depend on its current format.
  if (Object.keys(input).length !== 1 || typeof fcmToken !== "string" || !/^[\x21-\x7e]{1,2048}$/.test(fcmToken)) {
    return error(400, "invalid_fcm_token");
  }
  const protectedToken = await protectToken(fcmToken, env.FCM_REGISTRATION_KEY);
  const revision = crypto.randomUUID();
  if (manageToken !== undefined) {
    const manageHash = await hashCapability("manage", manageToken);
    const result = await database(() => env.DB.prepare(
      "UPDATE registrations SET fcm_ciphertext = ?2, revision = ?3 WHERE manage_hash = ?1",
    ).bind(manageHash, protectedToken, revision).run());
    return (result.meta.changes ?? 0) > 0 ? empty() : unauthorized();
  }

  const sendToken = hex(crypto.getRandomValues(new Uint8Array(32)));
  const newManageToken = hex(crypto.getRandomValues(new Uint8Array(32)));
  const [sendHash, manageHash] = await Promise.all([
    hashCapability("send", sendToken),
    hashCapability("manage", newManageToken),
  ]);
  await database(() => env.DB.prepare(
    "INSERT INTO registrations (send_hash, manage_hash, fcm_ciphertext, revision) VALUES (?1, ?2, ?3, ?4)",
  ).bind(sendHash, manageHash, protectedToken, revision).run());
  return json({ send_token: sendToken, manage_token: newManageToken }, 201);
}

async function revoke(env: Env, token: string): Promise<Response> {
  const [sendHash, manageHash] = await Promise.all([
    hashCapability("send", token),
    hashCapability("manage", token),
  ]);
  await database(() => env.DB.prepare(
    "DELETE FROM registrations WHERE send_hash = ?1 OR manage_hash = ?2",
  ).bind(sendHash, manageHash).run());
  return empty();
}

async function send(request: Request, env: Env, token: string): Promise<Response> {
  const input = await body(request);
  if (input instanceof Response) return input;
  const ciphertext = input.ciphertext;
  if (Object.keys(input).length !== 1 || typeof ciphertext !== "string") return error(400, "invalid_ciphertext");
  if (ciphertext.length > ciphertextLimit) return error(413, "ciphertext_too_large");
  if (!isBase64url(ciphertext)) return error(400, "invalid_ciphertext");

  const sendHash = await hashCapability("send", token);
  const now = Date.now();
  const minute = Math.floor(now / windowMs);
  // Atomically take one slot and obtain that registration's target. No isolate-local counter.
  const row = await database(() => env.DB.prepare(`
    UPDATE registrations SET minute_count = CASE WHEN minute = ?2 THEN minute_count + 1 ELSE 1 END, minute = ?2
    WHERE send_hash = ?1 AND (minute < ?2 OR (minute = ?2 AND minute_count < ?3))
    RETURNING fcm_ciphertext, revision
  `).bind(sendHash, minute, perMinute).first<{ fcm_ciphertext: string; revision: string }>());
  if (!row) {
    const exists = await database(() => env.DB.prepare("SELECT 1 FROM registrations WHERE send_hash = ?1").bind(sendHash).first());
    if (!exists) return unauthorized();
    return error(429, "rate_limited", { "Retry-After": String(Math.ceil((windowMs - now % windowMs) / 1000)) });
  }

  const fcmToken = await recoverToken(row.fcm_ciphertext, env.FCM_REGISTRATION_KEY);
  const result = await deliverFcm(env, fcmToken, ciphertext);
  if (result === "accepted") return json({ status: "accepted" }, 202);
  if (result === "unregistered") {
    // An old FCM response must not delete a refreshed registration.
    const deleted = await database(() => env.DB.prepare(
      "DELETE FROM registrations WHERE send_hash = ?1 AND revision = ?2",
    ).bind(sendHash, row.revision).run());
    if (deleted.meta.changes) return error(410, "unregistered");
    return error(409, "registration_changed");
  }
  if (result === "unavailable") return error(503, "fcm_unavailable");
  return error(502, "fcm_rejected");
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    try {
      const path = new URL(request.url).pathname;
      switch (path) {
        case "/v1/registrations": {
          if (request.method === "POST") return await saveRegistration(request, env);
          if (request.method !== "PATCH" && request.method !== "DELETE") {
            return error(405, "method_not_allowed", { Allow: "POST, PATCH, DELETE" });
          }
          const token = bearer(request);
          if (!token) return unauthorized();
          if (request.method === "PATCH") return await saveRegistration(request, env, token);
          return await revoke(env, token);
        }
        case "/v1/send": {
          if (request.method !== "POST") return error(405, "method_not_allowed", { Allow: "POST" });
          const token = bearer(request);
          if (!token) return unauthorized();
          return await send(request, env, token);
        }
        default:
          return error(404, "not_found");
      }
    } catch (err) {
      if (err instanceof BodyError) return error(err.kind === "too_large" ? 413 : 400, err.kind);
      if (err instanceof StorageError) {
        console.error(JSON.stringify({ event: "storage_unavailable" }));
        return error(503, "storage_unavailable");
      }
      console.error(JSON.stringify({ event: "internal_error" }));
      return error(500, "internal_error");
    }
  },
} satisfies ExportedHandler<Env>;
