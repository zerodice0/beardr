import { base64url, decodeBase64, isBase64url, oauthCacheKey, utf8 } from "./encoding";
import { boundedJson, isObject } from "./http";

const oauthUrl = "https://oauth2.googleapis.com/token";
const scope = "https://www.googleapis.com/auth/firebase.messaging";
const timeoutMs = 5000;
const refreshMarginMs = 60_000;
const cronRefreshMarginMs = 10 * 60_000;
const utf8Decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

interface AccessToken {
  value: string;
  expiresAt: number;
  revision?: string;
}

interface CacheRow {
  revision: string;
  expires_at: number;
  ciphertext: string;
}

class OAuthConfigurationError extends Error {}

// Some Fetch runtimes return an opaque redirect instead of exposing the 3xx status.
function isRedirect(response: { readonly type: string; readonly status: number }): boolean {
  return response.type === "opaqueredirect" || (response.status >= 300 && response.status < 400);
}

export async function signAssertion(email: string, pem: string, now: number): Promise<string> {
  const match = /^-----BEGIN PRIVATE KEY-----\s+([A-Za-z0-9+/=\s]+)-----END PRIVATE KEY-----\s*$/.exec(pem);
  if (!match || pem.length > 8192) throw new Error("invalid PKCS#8 key");
  const algorithm = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
  const key = await crypto.subtle.importKey("pkcs8", decodeBase64(match[1].replace(/\s/g, "")), algorithm, false, ["sign"]);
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
  return { value, expiresAt: now + Math.min(seconds, 3600) * 1000 };
}

function cacheAAD(env: Env, revision: string, expiresAt: number): Uint8Array {
  return utf8.encode(JSON.stringify([
    "beardr/fcm-oauth-cache/v1", env.FCM_CLIENT_EMAIL, env.FCM_PROJECT_ID,
    env.FCM_REGISTRATION_KEY_VERSION, revision, expiresAt,
  ]));
}

async function readCachedToken(env: Env, key: CryptoKey, row: CacheRow, margin: number): Promise<AccessToken | undefined> {
  if (!Number.isSafeInteger(row.expires_at) || row.expires_at <= Date.now() + margin) return;
  try {
    if (row.ciphertext.length > 5500) return;
    const [iv, payload, extra] = row.ciphertext.split(".");
    if (!iv || iv.length !== 16 || !payload || extra !== undefined || !isBase64url(iv) || !isBase64url(payload)) return;
    const clear = await crypto.subtle.decrypt({
      name: "AES-GCM", iv: decodeBase64(iv), additionalData: cacheAAD(env, row.revision, row.expires_at),
    }, key, decodeBase64(payload));
    const value = utf8Decoder.decode(clear);
    if (isAccessToken(value) && row.expires_at > Date.now() + margin) {
      return { value, expiresAt: row.expires_at, revision: row.revision };
    }
  } catch {
    // An unauthentic row is a miss; never log the row or the decrypted value.
  }
}

async function getAccessToken(env: Env, margin = refreshMarginMs): Promise<AccessToken> {
  const row = await env.DB.prepare("SELECT revision, expires_at, ciphertext FROM oauth_cache WHERE id = 1").first<CacheRow>();
  const key = await oauthCacheKey(env.FCM_REGISTRATION_KEYS, env.FCM_REGISTRATION_KEY_VERSION).catch(() => {
    throw new OAuthConfigurationError();
  });
  if (row) {
    const token = await readCachedToken(env, key, row, margin);
    if (token) return token;
  }

  const token = await issueAccessToken(env);
  const now = Date.now();
  if (token.expiresAt <= now) throw new Error("expired OAuth response");
  if (token.expiresAt <= now + refreshMarginMs) return token;
  const revision = crypto.randomUUID();
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const encrypted = await crypto.subtle.encrypt({
    name: "AES-GCM", iv, additionalData: cacheAAD(env, revision, token.expiresAt),
  }, key, utf8.encode(token.value));
  const ciphertext = `${base64url(iv)}.${base64url(new Uint8Array(encrypted))}`;
  // Only one contender can publish for the revision (or empty cache) it read.
  // Others may still use their fresh token without mutating the shared cache.
  const result = await (row ? env.DB.prepare(`
    UPDATE oauth_cache SET revision = ?1, expires_at = ?2, ciphertext = ?3 WHERE id = 1 AND revision = ?4
  `).bind(revision, token.expiresAt, ciphertext, row.revision) : env.DB.prepare(`
    INSERT INTO oauth_cache (id, revision, expires_at, ciphertext) VALUES (1, ?1, ?2, ?3)
    ON CONFLICT(id) DO NOTHING
  `).bind(revision, token.expiresAt, ciphertext)).run();
  if (!result.meta.changes) return token;
  console.log(JSON.stringify({ event: "oauth_cache_refreshed" }));
  return { ...token, revision };
}

export async function warmFcmCache(env: Env): Promise<void> {
  if (!fcmConfigured(env)) return;
  try {
    await getAccessToken(env, cronRefreshMarginMs);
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
    const accessToken = await getAccessToken(env);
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
    if (response.status === 401 && accessToken.revision) {
      await env.DB.prepare("DELETE FROM oauth_cache WHERE id = 1 AND revision = ?1").bind(accessToken.revision).run();
    }
    if (response.status === 429) return { kind: "unavailable", retryAfter: retryAfterHeader(response.headers.get("Retry-After")) };
    if (response.status === 401 || response.status >= 500) return { kind: "unavailable" };
    return { kind: "rejected" };
  } catch (err) {
    return { kind: err instanceof OAuthConfigurationError ? "configuration_error" : "unavailable" };
  }
}
