import { base64url, decodeBase64, utf8 } from "./encoding";
import { boundedJson, isObject } from "./http";

const oauthUrl = "https://oauth2.googleapis.com/token";
const scope = "https://www.googleapis.com/auth/firebase.messaging";
const timeoutMs = 5000;
const refreshMarginMs = 60_000;

interface ServiceAccount {
  email: string;
  privateKey: string;
}

// Only completed credential data is reusable across requests. Never cache fetch promises.
let cached: { account: ServiceAccount; value: string; expiresAt: number } | undefined;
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

async function getAccessToken(account: ServiceAccount): Promise<string> {
  const now = Date.now();
  if (cached && cached.expiresAt > now + refreshMarginMs && cached.account.email === account.email &&
      cached.account.privateKey === account.privateKey) return cached.value;

  let assertion: string;
  try {
    assertion = await signAssertion(account.email, account.privateKey, now);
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
  if (typeof value !== "string" || !/^[A-Za-z0-9_~.+/=-]+$/.test(value) || value.length > 4096 ||
      typeof seconds !== "number" || !Number.isSafeInteger(seconds) || seconds < 1 ||
      typeof data.token_type !== "string" || data.token_type.toLowerCase() !== "bearer") {
    throw new Error("invalid oauth response");
  }
  cached = { account, value, expiresAt: now + Math.min(seconds, 3600) * 1000 };
  return value;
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
    const accessToken = await getAccessToken({ email: env.FCM_CLIENT_EMAIL, privateKey: env.FCM_PRIVATE_KEY });
    const signal = AbortSignal.timeout(timeoutMs);
    const response = await fetch(`https://fcm.googleapis.com/v1/projects/${env.FCM_PROJECT_ID}/messages:send`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${accessToken}` },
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
    if (response.status === 401 && cached?.value === accessToken) cached = undefined;
    if (response.status === 429) return { kind: "unavailable", retryAfter: retryAfterHeader(response.headers.get("Retry-After")) };
    if (response.status === 401 || response.status >= 500) return { kind: "unavailable" };
    return { kind: "rejected" };
  } catch (err) {
    return { kind: err instanceof OAuthConfigurationError ? "configuration_error" : "unavailable" };
  }
}
