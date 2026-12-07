export const utf8 = new TextEncoder();
const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

export function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function base64url(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function decodeBase64(text: string): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/")), (char) => char.charCodeAt(0));
}

export function isBase64url(text: string): boolean {
  if (!/^[A-Za-z0-9_-]+$/.test(text)) return false;
  const last = alphabet.indexOf(text.charAt(text.length - 1));
  switch (text.length % 4) {
    case 0: return true;
    case 2: return (last & 15) === 0;
    case 3: return (last & 3) === 0;
    default: return false;
  }
}

export async function hashCapability(purpose: "send" | "manage", token: string): Promise<string> {
  return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", utf8.encode(`${purpose}:${token}`))));
}

function registrationSecret(keyring: string, version: string): string {
  if (!/^[a-zA-Z0-9_-]{1,32}$/.test(version)) throw new Error("invalid key version");
  const keys: unknown = JSON.parse(keyring);
  if (typeof keys !== "object" || keys === null || !Object.hasOwn(keys, version)) throw new Error("missing key version");
  const secret = (keys as Record<string, unknown>)[version];
  if (typeof secret !== "string" || !/^[0-9a-f]{64}$/.test(secret)) throw new Error("invalid registration key");
  return secret;
}

function registrationSecretBytes(keyring: string, version: string): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(registrationSecret(keyring, version).match(/../g)!, (pair) => Number.parseInt(pair, 16));
}

async function registrationKey(keyring: string, version: string): Promise<CryptoKey> {
  return crypto.subtle.importKey("raw", registrationSecretBytes(keyring, version), "AES-GCM", false, ["encrypt", "decrypt"]);
}

export async function oauthCacheKey(keyring: string, version: string): Promise<CryptoKey> {
  const source = await crypto.subtle.importKey("raw", registrationSecretBytes(keyring, version), "HKDF", false, ["deriveKey"]);
  return crypto.subtle.deriveKey({
    name: "HKDF", hash: "SHA-256", salt: new Uint8Array(32), info: utf8.encode("beardr/fcm-oauth-cache/v1"),
  }, source, { name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
}

export async function registrationBucket(prefix: string, day: number, keyring: string, version: string): Promise<string> {
  const secret = registrationSecret(keyring, version);
  // Derive domain-separated HMAC key material so raw IPs are not stored in D1.
  const material = await crypto.subtle.digest("SHA-256", utf8.encode(`beardr/ip-budget/v1:${secret}`));
  const key = await crypto.subtle.importKey("raw", material, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return hex(new Uint8Array(await crypto.subtle.sign("HMAC", key, utf8.encode(`${day}:${prefix}`))));
}

function tokenAAD(version: string, sendHash: string): Uint8Array {
  return utf8.encode(`beardr/fcm-token/v1:${version}:${sendHash}`);
}

export async function protectToken(token: string, keyring: string, version: string, sendHash: string): Promise<string> {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const encrypted = await crypto.subtle.encrypt(
    { name: "AES-GCM", iv, additionalData: tokenAAD(version, sendHash) },
    await registrationKey(keyring, version), utf8.encode(token),
  );
  return `${version}.${base64url(iv)}.${base64url(new Uint8Array(encrypted))}`;
}

export async function recoverToken(stored: string, keyring: string, sendHash: string): Promise<string> {
  const [version, iv, encrypted, extra] = stored.split(".");
  if (!iv || !encrypted || extra !== undefined) throw new Error("invalid stored token");
  const data = await crypto.subtle.decrypt(
    { name: "AES-GCM", iv: decodeBase64(iv), additionalData: tokenAAD(version, sendHash) },
    await registrationKey(keyring, version), decodeBase64(encrypted),
  );
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(data);
}
