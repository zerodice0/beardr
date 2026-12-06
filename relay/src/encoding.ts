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

async function registrationKey(secret: string): Promise<CryptoKey> {
  if (!/^[0-9a-f]{64}$/.test(secret)) throw new Error("invalid registration key");
  const bytes = Uint8Array.from(secret.match(/../g)!, (pair) => Number.parseInt(pair, 16));
  return crypto.subtle.importKey("raw", bytes, "AES-GCM", false, ["encrypt", "decrypt"]);
}

export async function protectToken(token: string, secret: string): Promise<string> {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const encrypted = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, await registrationKey(secret), utf8.encode(token));
  return `${base64url(iv)}.${base64url(new Uint8Array(encrypted))}`;
}

export async function recoverToken(stored: string, secret: string): Promise<string> {
  const [iv, encrypted] = stored.split(".");
  const data = await crypto.subtle.decrypt({ name: "AES-GCM", iv: decodeBase64(iv) }, await registrationKey(secret), decodeBase64(encrypted));
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(data);
}
