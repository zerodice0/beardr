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

  const assertion = await signAssertion(account.email, account.privateKey, now);
  const response = await fetch(oauthUrl, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer", assertion }),
    redirect: "error",
    signal: AbortSignal.timeout(timeoutMs),
  });
  if (!response.ok) {
    await response.body?.cancel();
    throw new Error("oauth rejected assertion");
  }
  const data = await boundedJson(response, 8192);
  const value = data.access_token;
  const seconds = data.expires_in;
  if (typeof value !== "string" || !/^[A-Za-z0-9_~.+/=-]+$/.test(value) || value.length > 4096 ||
      typeof seconds !== "number" || !Number.isSafeInteger(seconds) || seconds < 1 || seconds > 3600 ||
      typeof data.token_type !== "string" || data.token_type.toLowerCase() !== "bearer") {
    throw new Error("invalid oauth response");
  }
  cached = { account, value, expiresAt: now + seconds * 1000 };
  return value;
}

type FcmResult = "accepted" | "unregistered" | "unavailable" | "rejected";

export async function deliverFcm(env: Env, token: string, ciphertext: string): Promise<FcmResult> {
  const project = env.FCM_PROJECT_ID;
  if (project === "replace-with-firebase-project-id" || !/^[a-z][a-z0-9-]{4,28}[a-z0-9]$/.test(project) ||
      !env.FCM_CLIENT_EMAIL || !env.FCM_PRIVATE_KEY) return "unavailable";

  try {
    const accessToken = await getAccessToken({ email: env.FCM_CLIENT_EMAIL, privateKey: env.FCM_PRIVATE_KEY });
    const response = await fetch(`https://fcm.googleapis.com/v1/projects/${project}/messages:send`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${accessToken}` },
      body: JSON.stringify({ message: { token, data: { ciphertext }, android: { ttl: "300s" } } }),
      redirect: "error",
      signal: AbortSignal.timeout(timeoutMs),
    });
    if (response.status === 404) {
      const { error } = await boundedJson(response, 8192);
      if (isObject(error) && Array.isArray(error.details) && error.details.some((detail: unknown) =>
        isObject(detail) && detail["@type"] === "type.googleapis.com/google.firebase.fcm.v1.FcmError" &&
        detail.errorCode === "UNREGISTERED")) return "unregistered";
      return "rejected";
    }
    await response.body?.cancel();
    if (response.ok) return "accepted";
    if (response.status === 401 && cached?.value === accessToken) cached = undefined;
    if (response.status === 401 || response.status === 429 || response.status >= 500) return "unavailable";
    return "rejected";
  } catch {
    return "unavailable";
  }
}
