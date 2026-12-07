import { base64url, decodeBase64, isBase64url, utf8 } from "./encoding";
import { boundedJson, isObject } from "./http";

const oauthUrl = "https://oauth2.googleapis.com/token";
const scope = "https://www.googleapis.com/auth/firebase.messaging";
const timeoutMs = 5000;
const refreshMarginMs = 60_000;
const cronRefreshMarginMs = 35 * 60_000;
const minInvalidationAgeMs = 5 * 60_000;
const cacheDomain = "beardr/fcm-oauth-cache/v2";
const utf8Decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

interface AccessToken {
  value: string;
  issuedAt: number;
  expiresAt: number;
  revision: string;
  published?: true;
}

interface CacheRow {
  revision: string;
  issued_at: number;
  expires_at: number;
  ciphertext: string;
}

interface CacheConfig {
  id: string;
  context: string;
  key: CryptoKey;
}

// Only resolved, configuration-scoped data is shared across requests, never binding I/O.
let fallbackToken: { configId: string; token: AccessToken } | undefined;

class OAuthConfigurationError extends Error {}

// Some Fetch runtimes return an opaque redirect instead of exposing the 3xx status.
function isRedirect(response: { readonly type: string; readonly status: number }): boolean {
  return response.type === "opaqueredirect" || (response.status >= 300 && response.status < 400);
}

function privateKeyBytes(pem: string): Uint8Array<ArrayBuffer> {
  if (pem.length > 8192) throw new Error("invalid PKCS#8 key");
  const match = /^-----BEGIN PRIVATE KEY-----\s+([A-Za-z0-9+/=\s]+)-----END PRIVATE KEY-----\s*$/.exec(pem);
  if (!match) throw new Error("invalid PKCS#8 key");
  return decodeBase64(match[1].replace(/\s/g, ""));
}

export async function signAssertion(email: string, pem: string, now: number): Promise<string> {
  const algorithm = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
  const bytes = privateKeyBytes(pem);
  const key = await crypto.subtle.importKey("pkcs8", bytes, algorithm, false, ["sign"]).finally(() => bytes.fill(0));
  const iat = Math.floor(now / 1000);
  const header = base64url(utf8.encode(JSON.stringify({ alg: "RS256", typ: "JWT" })));
  const claims = base64url(utf8.encode(JSON.stringify({ iss: email, aud: oauthUrl, scope, iat, exp: iat + 3600 })));
  const unsigned = `${header}.${claims}`;
  const signed = await crypto.subtle.sign(algorithm, key, utf8.encode(unsigned));
  return `${unsigned}.${base64url(new Uint8Array(signed))}`;
}

function isAccessToken(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 4096 && !/[^A-Za-z0-9_~.+/=-]/.test(value);
}

async function issueAccessToken(env: Env): Promise<AccessToken> {
  const now = Date.now();
  let assertion: string;
  try {
    assertion = await signAssertion(env.FCM_CLIENT_EMAIL, env.FCM_PRIVATE_KEY, now);
  } catch {
    throw new OAuthConfigurationError();
  }
  const response = await fetch(oauthUrl, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer", assertion }),
    // Manual mode prevents forwarding credentials without relying on a compatibility flag.
    redirect: "manual",
    signal: AbortSignal.timeout(timeoutMs),
  });
  if (isRedirect(response)) {
    await response.body?.cancel();
    throw new Error("unexpected OAuth redirect");
  }
  if (!response.ok) {
    if (response.status === 400 || response.status === 401 || response.status === 403) {
      const data = await boundedJson(response, 8192).catch(() => undefined);
      if (response.status !== 400 || (typeof data?.error === "string" && [
        "invalid_grant", "invalid_client", "unauthorized_client", "invalid_scope", "unsupported_grant_type", "invalid_request",
      ].includes(data.error))) throw new OAuthConfigurationError();
    } else {
      await response.body?.cancel();
    }
    throw new Error("oauth rejected assertion");
  }
  const data = await boundedJson(response, 8192);
  const value = data.access_token;
  const seconds = data.expires_in;
  if (!isAccessToken(value) || typeof seconds !== "number" || !Number.isSafeInteger(seconds) || seconds < 1 ||
      typeof data.token_type !== "string" || data.token_type.toLowerCase() !== "bearer") {
    throw new Error("invalid oauth response");
  }
  return { value, issuedAt: now, expiresAt: now + Math.min(seconds, 3600) * 1000, revision: crypto.randomUUID() };
}

async function cacheConfig(env: Env): Promise<CacheConfig> {
  try {
    const context = JSON.stringify([cacheDomain, env.FCM_CLIENT_EMAIL, env.FCM_PROJECT_ID, scope]);
    const bytes = privateKeyBytes(env.FCM_PRIVATE_KEY);
    const source = await crypto.subtle.importKey("raw", bytes, "HKDF", false, ["deriveKey"])
      .finally(() => bytes.fill(0));
    const salt = new Uint8Array(32);
    const kdf = (purpose: string) => ({ name: "HKDF", hash: "SHA-256", salt, info: utf8.encode(`${cacheDomain}/${purpose}`) });
    const [key, fingerprintKey] = await Promise.all([
      crypto.subtle.deriveKey(kdf("encryption"), source, { name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]),
      crypto.subtle.deriveKey(kdf("fingerprint"), source, { name: "HMAC", hash: "SHA-256", length: 256 }, false, ["sign"]),
    ]);
    const id = base64url(new Uint8Array(await crypto.subtle.sign("HMAC", fingerprintKey, utf8.encode(context))));
    return { id, context, key };
  } catch {
    throw new OAuthConfigurationError();
  }
}

function cacheAAD(config: CacheConfig, revision: string, issuedAt: number, expiresAt: number): Uint8Array {
  return utf8.encode(JSON.stringify([config.context, config.id, revision, issuedAt, expiresAt]));
}

async function readCachedToken(config: CacheConfig, row: CacheRow, margin: number): Promise<AccessToken | undefined> {
  if (!Number.isSafeInteger(row.issued_at) || !Number.isSafeInteger(row.expires_at) ||
      row.expires_at <= Date.now() + margin || typeof row.revision !== "string" ||
      typeof row.ciphertext !== "string" || row.ciphertext.length > 5500) return;
  try {
    const [iv, payload, extra] = row.ciphertext.split(".");
    if (!iv || iv.length !== 16 || !payload || extra !== undefined || !isBase64url(iv) || !isBase64url(payload)) return;
    const clear = await crypto.subtle.decrypt({
      name: "AES-GCM", iv: decodeBase64(iv), additionalData: cacheAAD(config, row.revision, row.issued_at, row.expires_at),
    }, config.key, decodeBase64(payload));
    const value = utf8Decoder.decode(clear);
    if (isAccessToken(value) && row.expires_at > Date.now() + margin) {
      return { value, issuedAt: row.issued_at, expiresAt: row.expires_at, revision: row.revision, published: true };
    }
  } catch {
    // An unauthentic row is a miss; never log the row or the decrypted value.
  }
}

async function publishToken(env: Env, config: CacheConfig, token: AccessToken, row: CacheRow | null): Promise<AccessToken> {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const encrypted = await crypto.subtle.encrypt({
    name: "AES-GCM", iv, additionalData: cacheAAD(config, token.revision, token.issuedAt, token.expiresAt),
  }, config.key, utf8.encode(token.value));
  const ciphertext = `${base64url(iv)}.${base64url(new Uint8Array(encrypted))}`;
  // Only one contender can publish for the revision (or empty cache) it read.
  try {
    const result = await (row ? env.DB.prepare(`
      UPDATE oauth_cache_v2 SET revision = ?2, issued_at = ?3, expires_at = ?4, ciphertext = ?5
      WHERE config_id = ?1 AND revision = ?6
    `).bind(config.id, token.revision, token.issuedAt, token.expiresAt, ciphertext, row.revision) : env.DB.prepare(`
      INSERT INTO oauth_cache_v2 (config_id, revision, issued_at, expires_at, ciphertext) VALUES (?1, ?2, ?3, ?4, ?5)
      ON CONFLICT(config_id) DO NOTHING
    `).bind(config.id, token.revision, token.issuedAt, token.expiresAt, ciphertext)).run();
    if (result.meta.changes) {
      console.log(JSON.stringify({ event: "oauth_cache_refreshed" }));
      return { ...token, published: true };
    }
  } catch {
    console.error(JSON.stringify({ event: "oauth_cache_storage_error", operation: "write" }));
  }
  return token;
}

async function getAccessToken(env: Env, config: CacheConfig, margin = refreshMarginMs): Promise<AccessToken> {
  let row: CacheRow | null | undefined;
  try {
    row = await env.DB.prepare(`
      SELECT revision, issued_at, expires_at, ciphertext FROM oauth_cache_v2 WHERE config_id = ?1
    `).bind(config.id).first<CacheRow>();
  } catch {
    console.error(JSON.stringify({ event: "oauth_cache_storage_error", operation: "read" }));
    if (fallbackToken?.configId === config.id && fallbackToken.token.expiresAt > Date.now() + refreshMarginMs) {
      return fallbackToken.token;
    }
  }
  let token = row ? await readCachedToken(config, row, margin) : undefined;
  if (!token) {
    token = await issueAccessToken(env);
    if (row !== undefined && token.expiresAt > Date.now() + refreshMarginMs) token = await publishToken(env, config, token, row);
  }
  if (token.expiresAt <= Date.now()) throw new Error("expired OAuth response");
  fallbackToken = { configId: config.id, token };
  return token;
}

async function invalidateOnUnauthorized(env: Env, config: CacheConfig, token: AccessToken): Promise<void> {
  console.warn(JSON.stringify({ event: "fcm_unauthorized" }));
  // IAM failures can reject even newly issued tokens; avoid an issue/write/delete loop.
  if (Date.now() - token.issuedAt < minInvalidationAgeMs) return;
  if (fallbackToken?.configId === config.id && fallbackToken.token.revision === token.revision) fallbackToken = undefined;
  if (!token.published) return;
  try {
    await env.DB.prepare("DELETE FROM oauth_cache_v2 WHERE config_id = ?1 AND revision = ?2")
      .bind(config.id, token.revision).run();
  } catch {
    console.error(JSON.stringify({ event: "oauth_cache_storage_error", operation: "delete" }));
  }
}

export async function warmFcmCache(env: Env): Promise<void> {
  if (!fcmConfigured(env)) return;
  try {
    await getAccessToken(env, await cacheConfig(env), cronRefreshMarginMs);
    console.log(JSON.stringify({ event: "oauth_cache_cron" }));
  } catch {
    throw new Error("FCM OAuth cache refresh failed");
  }
}

type FcmResult = { kind: "accepted" | "unregistered" | "invalid_registration" | "rejected" | "configuration_error" } |
  { kind: "unavailable"; retryAfter?: string };

export function fcmConfigured(env: Env): boolean {
  return typeof env.FCM_PROJECT_ID === "string" && env.FCM_PROJECT_ID !== "replace-with-firebase-project-id" &&
    /^[a-z][a-z0-9-]{4,28}[a-z0-9]$/.test(env.FCM_PROJECT_ID) &&
    /^[^@\s]+@[^@\s]+$/.test(env.FCM_CLIENT_EMAIL ?? "") && Boolean(env.FCM_PRIVATE_KEY);
}

function retryAfterHeader(value: string | null): string | undefined {
  if (!value) return;
  if (/^\d{1,10}$/.test(value)) return value;
  if (!/^(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun), \d{2} [A-Z][a-z]{2} \d{4} \d{2}:\d{2}:\d{2} GMT$/.test(value)) return;
  const date = new Date(value);
  if (Number.isFinite(date.getTime()) && date.toUTCString() === value) return value;
}

export async function deliverFcm(env: Env, token: string, ciphertext: string, registrationId: string): Promise<FcmResult> {
  if (!fcmConfigured(env)) return { kind: "configuration_error" };

  try {
    const config = await cacheConfig(env);
    const accessToken = await getAccessToken(env, config);
    const signal = AbortSignal.timeout(timeoutMs);
    const response = await fetch(`https://fcm.googleapis.com/v1/projects/${env.FCM_PROJECT_ID}/messages:send`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${accessToken.value}` },
      body: JSON.stringify({ message: { token, data: { ciphertext, registration_id: registrationId }, android: { ttl: "300s", priority: "high" } } }),
      redirect: "manual",
      signal,
    });
    if (isRedirect(response)) {
      await response.body?.cancel();
      return { kind: "rejected" };
    }
    if (response.status === 404 || response.status === 400) {
      const data = await boundedJson(response, 8192).catch(() => undefined);
      signal.throwIfAborted();
      const error = data?.error;
      const hasCode = (code: string) => isObject(error) && Array.isArray(error.details) &&
        error.details.some((detail: unknown) => isObject(detail) &&
          detail["@type"] === "type.googleapis.com/google.firebase.fcm.v1.FcmError" && detail.errorCode === code);
      if (response.status === 404 && hasCode("UNREGISTERED")) return { kind: "unregistered" };
      // INVALID_ARGUMENT alone can refer to the message; delete only for Google's explicit invalid-token response.
      if (response.status === 400 && hasCode("INVALID_ARGUMENT") && isObject(error) &&
        error.message === "The registration token is not a valid FCM registration token") {
        return { kind: "invalid_registration" };
      }
      return { kind: "rejected" };
    }
    await response.body?.cancel();
    if (response.ok) return { kind: "accepted" };
    if (response.status === 401) await invalidateOnUnauthorized(env, config, accessToken);
    if (response.status === 429) return { kind: "unavailable", retryAfter: retryAfterHeader(response.headers.get("Retry-After")) };
    if (response.status === 401 || response.status >= 500) return { kind: "unavailable" };
    return { kind: "rejected" };
  } catch (err) {
    return { kind: err instanceof OAuthConfigurationError ? "configuration_error" : "unavailable" };
  }
}
