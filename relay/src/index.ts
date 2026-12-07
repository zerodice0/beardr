import { hashCapability, hex, isBase64url, protectToken, recoverToken, registrationBucket } from "./encoding";
import { deliverFcm, fcmConfigured, warmFcmCache } from "./fcm";
import { BodyError, boundedJson, error, json } from "./http";
import { ipPrefix } from "./ip";
import { registrationLimits, type RegistrationLimits } from "./registration-limits";

const bodyLimit = 8192;
const ciphertextLimit = 4000;
const perMinute = 10;
const windowMs = 60_000;
const dayMs = 86_400_000;
const cleanupBatch = 250;
const utcDay = (now: number) => Math.floor(now / dayMs);
const untilNextDay = (now: number) => String(Math.ceil((dayMs - now % dayMs) / 1000));

class StorageError extends Error {
  constructor(readonly detail: "daily_quota" | "storage_full" | "other") { super("storage unavailable"); }
}

async function database<T>(query: () => Promise<T>): Promise<T> {
  try {
    return await query();
  } catch (err) {
    const message = err instanceof Error ? err.message : "";
    if (/exceeded D1's free tier daily row (?:read|write) limit\b/i.test(message)) throw new StorageError("daily_quota");
    if (/exceeded maximum DB size\b|exceeded D1's maximum account storage limit\b/i.test(message)) {
      throw new StorageError("storage_full");
    }
    throw new StorageError("other");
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

function registrationAsnBucket(request: Request): string {
  const asn = request.cf?.asn;
  // Metadata may be missing. Do not let these requests bypass the ASN limit.
  return typeof asn === "number" && Number.isInteger(asn) && asn > 0 && asn <= 0xffff_ffff
    ? `asn:${asn}` : "asn:unknown";
}

async function saveRegistration(request: Request, env: Env, limits: RegistrationLimits, manageToken?: string): Promise<Response> {
  const input = await body(request);
  if (input instanceof Response) return input;
  const fcmToken = input.fcm_token;
  if (Object.keys(input).length !== 1 || typeof fcmToken !== "string" || !/^[\x21-\x7e]{1,512}$/.test(fcmToken)) {
    return error(400, "invalid_fcm_token");
  }
  const now = Date.now();
  const day = utcDay(now);
  const revision = crypto.randomUUID();
  const keyring = env.FCM_REGISTRATION_KEYS;
  const keyVersion = env.FCM_REGISTRATION_KEY_VERSION;
  if (manageToken !== undefined) {
    const manageHash = await hashCapability("manage", manageToken);
    const registration = await database(() => env.DB.prepare(
      "SELECT send_hash FROM registrations WHERE manage_hash = ?1 AND expires_day > ?2",
    ).bind(manageHash, day).first<{ send_hash: string }>());
    if (!registration) return unauthorized();
    const protectedToken = await protectToken(fcmToken, keyring, keyVersion, registration.send_hash);
    const result = await database(() => env.DB.prepare(`
      UPDATE registrations SET fcm_ciphertext = ?2, revision = ?3, last_used_day = max(last_used_day, ?4)
      WHERE manage_hash = ?1 AND expires_day > ?4
    `).bind(manageHash, protectedToken, revision, day).run());
    return (result.meta.changes ?? 0) > 0 ? empty() : unauthorized();
  }

  const sendToken = hex(crypto.getRandomValues(new Uint8Array(32)));
  const newManageToken = hex(crypto.getRandomValues(new Uint8Array(32)));
  const registrationId = hex(crypto.getRandomValues(new Uint8Array(16)));
  // Only Cloudflare's address header is used; invalid or missing addresses share one prefix bucket.
  const prefix = ipPrefix(request.headers.get("CF-Connecting-IP") ?? "");
  const asnBucket = registrationAsnBucket(request);
  const [sendHash, manageHash, ipBucket] = await Promise.all([
    hashCapability("send", sendToken), hashCapability("manage", newManageToken),
    registrationBucket(prefix, day, keyring, keyVersion),
  ]);
  const protectedToken = await protectToken(fcmToken, keyring, keyVersion, sendHash);
  // A D1 batch is transactional: denied registrations write no counters or registration rows.
  const increment = (bucket: string) => env.DB.prepare(`
    INSERT INTO registration_budgets (day, bucket, count)
    SELECT ?1, ?2, 1 WHERE EXISTS(SELECT 1 FROM registrations WHERE send_hash = ?3 AND revision = ?4)
    ON CONFLICT(day, bucket) DO UPDATE SET count = count + 1
  `).bind(day, bucket, sendHash, revision);
  const limitingScope = `CASE
    WHEN coalesce((SELECT count FROM registration_budgets WHERE day = ?1 AND bucket = ''), 0) >= ?2 THEN 'global'
    WHEN coalesce((SELECT count FROM registration_budgets WHERE day = ?1 AND bucket = ?3), 0) >= ?4 THEN 'asn'
    WHEN coalesce((SELECT count FROM registration_budgets WHERE day = ?1 AND bucket = ?5), 0) >= ?6 THEN 'prefix'
  END`;
  const budget = [day, limits.global, asnBucket, limits.asn, ipBucket, limits.prefix] as const;
  const [inserted, denied] = await database(() => env.DB.batch<{ scope?: keyof RegistrationLimits | null }>([
    env.DB.prepare(`
      INSERT INTO registrations (send_hash, manage_hash, registration_id, fcm_ciphertext, revision, created_day, last_used_day)
      SELECT ?7, ?8, ?9, ?10, ?11, ?1, ?1
      WHERE (${limitingScope}) IS NULL
      RETURNING registration_id
    `).bind(...budget, sendHash, manageHash, registrationId, protectedToken, revision),
    // Check the cause in the same transaction and only when the insert was denied.
    env.DB.prepare(`
      SELECT (${limitingScope}) AS scope
      WHERE NOT EXISTS (SELECT 1 FROM registrations WHERE send_hash = ?7 AND revision = ?8)
    `).bind(...budget, sendHash, revision),
    increment(""), increment(ipBucket), increment(asnBucket),
  ]));
  if (!inserted.results.length) {
    const scope = denied.results[0]?.scope;
    if (!scope) throw new Error("Missing registration denial scope");
    console.log(JSON.stringify({ event: "registration_limited", scope }));
    return error(429, "registration_limited", { "Retry-After": untilNextDay(now) });
  }
  return json({ send_token: sendToken, manage_token: newManageToken, registration_id: registrationId }, 201);
}

async function revoke(env: Env, token: string): Promise<Response> {
  const [sendHash, manageHash] = await Promise.all([
    hashCapability("send", token), hashCapability("manage", token),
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
  if (!fcmConfigured(env)) return error(500, "fcm_configuration_error");

  const sendHash = await hashCapability("send", token);
  const now = Date.now();
  const minute = Math.floor(now / windowMs);
  const day = utcDay(now);
  const row = await database(() => env.DB.prepare(`
    UPDATE registrations SET minute_count = CASE WHEN minute = ?2 THEN minute_count + 1 ELSE 1 END,
      minute = ?2, last_used_day = max(last_used_day, ?4)
    WHERE send_hash = ?1 AND expires_day > ?4 AND (minute < ?2 OR (minute = ?2 AND minute_count < ?3))
    RETURNING fcm_ciphertext, registration_id, revision, has_sent
  `).bind(sendHash, minute, perMinute, day).first<{
    fcm_ciphertext: string; registration_id: string; revision: string; has_sent: number;
  }>());
  if (!row) {
    const exists = await database(() => env.DB.prepare(
      "SELECT 1 FROM registrations WHERE send_hash = ?1 AND expires_day > ?2",
    ).bind(sendHash, day).first());
    if (!exists) return unauthorized();
    return error(429, "rate_limited", { "Retry-After": String(Math.ceil((windowMs - now % windowMs) / 1000)) });
  }

  const fcmToken = await recoverToken(row.fcm_ciphertext, env.FCM_REGISTRATION_KEYS, sendHash);
  const result = await deliverFcm(env, fcmToken, ciphertext, row.registration_id);
  if (result.kind === "accepted") {
    if (!row.has_sent) {
      try {
        await database(() => env.DB.prepare(`
          UPDATE registrations SET has_sent = 1 WHERE send_hash = ?1 AND has_sent = 0
        `).bind(sendHash).run());
      } catch {
        // FCM accepted the message already; do not trigger a duplicate by reporting a send failure.
        console.error(JSON.stringify({ event: "registration_activation_failed" }));
      }
    }
    return json({ status: "accepted" }, 202);
  }
  if (result.kind === "unregistered" || result.kind === "invalid_registration") {
    const deleted = await database(() => env.DB.prepare(
      "DELETE FROM registrations WHERE send_hash = ?1 AND revision = ?2",
    ).bind(sendHash, row.revision).run());
    if (deleted.meta.changes) return error(410, result.kind);
    return error(409, "registration_changed");
  }
  if (result.kind === "configuration_error") return error(500, "fcm_configuration_error");
  if (result.kind === "unavailable") {
    return error(503, "fcm_unavailable", result.retryAfter ? { "Retry-After": result.retryAfter } : undefined);
  }
  return error(502, "fcm_rejected");
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    try {
      const limits = registrationLimits(env);
      const path = new URL(request.url).pathname;
      switch (path) {
        case "/v1/registrations": {
          if (request.method === "POST") return await saveRegistration(request, env, limits);
          if (request.method !== "PATCH" && request.method !== "DELETE") {
            return error(405, "method_not_allowed", { Allow: "POST, PATCH, DELETE" });
          }
          const token = bearer(request);
          if (!token) return unauthorized();
          if (request.method === "PATCH") return await saveRegistration(request, env, limits, token);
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
        return json({ error: "storage_unavailable", detail: err.detail }, 503,
          err.detail === "daily_quota" ? { "Retry-After": untilNextDay(Date.now()) } : undefined);
      }
      console.error(JSON.stringify({ event: "internal_error" }));
      return error(500, "internal_error");
    }
  },
  async scheduled(controller: ScheduledController, env: Env): Promise<void> {
    try {
      // Keep cleanup hourly even though OAuth warming runs every half hour.
      if (new Date(controller.scheduledTime).getUTCMinutes() === 7) {
        registrationLimits(env);
        const day = utcDay(controller.scheduledTime);
        await database(() => env.DB.batch([
          env.DB.prepare(`
            DELETE FROM registrations WHERE send_hash IN (
              SELECT send_hash FROM registrations WHERE expires_day <= ?1 ORDER BY expires_day LIMIT ?2
            )
          `).bind(day, cleanupBatch),
          env.DB.prepare(`
            DELETE FROM registration_budgets WHERE (day, bucket) IN (
              SELECT day, bucket FROM registration_budgets WHERE day < ?1 ORDER BY day, bucket LIMIT ?2
            )
          `).bind(day, cleanupBatch),
        ]));
      }
    } finally {
      await warmFcmCache(env);
    }
  },
} satisfies ExportedHandler<Env>;
