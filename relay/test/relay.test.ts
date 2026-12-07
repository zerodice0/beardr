import { applyD1Migrations, createScheduledController, type D1Migration } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import worker from "../src/index";
import { decodeBase64, hashCapability, utf8 } from "../src/encoding";

// All credentials are ephemeral or synthetic. The outbound stub never uses the network.
declare global {
  namespace Cloudflare {
    interface Env {
      TEST_MIGRATIONS: D1Migration[];
    }
  }
}

const fcmToken = "test-registration:opaque";
const message = { ciphertext: "Y2lwaGVydGV4dA" };
const oauth = "https://oauth2.googleapis.com/token";
const fcm = "https://fcm.googleapis.com/v1/projects/test-project/messages:send";
const invalidFcm = {
  error: { details: [{ "@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", errorCode: "UNREGISTERED" }] },
};
let testEnv: Env;
let key: CryptoKeyPair;
let pem: string;
let rotatedPem: string;
let accountNumber = 0;
const dayMs = 86_400_000;
const key1 = "01".repeat(32);
const key2 = "02".repeat(32);

async function generateServiceKey() {
  const pair = await crypto.subtle.generateKey({
    name: "RSASSA-PKCS1-v1_5", hash: "SHA-256", modulusLength: 2048,
    publicExponent: new Uint8Array([1, 0, 1]),
  }, true, ["sign", "verify"]);
  if (!("privateKey" in pair)) throw new Error("Expected RSA key pair");
  const pkcs8 = await crypto.subtle.exportKey("pkcs8", pair.privateKey);
  if (!(pkcs8 instanceof ArrayBuffer)) throw new Error("Expected PKCS#8 bytes");
  return { pair, pem: `-----BEGIN PRIVATE KEY-----\n${btoa(String.fromCharCode(...new Uint8Array(pkcs8)))}\n-----END PRIVATE KEY-----\n` };
}

beforeAll(async () => {
  await applyD1Migrations(env.DB, env.TEST_MIGRATIONS);
  ({ pair: key, pem } = await generateServiceKey());
  ({ pem: rotatedPem } = await generateServiceKey());
});

beforeEach(async () => {
  await env.DB.batch([
    env.DB.prepare("DELETE FROM registrations"), env.DB.prepare("DELETE FROM registration_budgets"),
    env.DB.prepare("DELETE FROM oauth_cache_v2"),
  ]);
  testEnv = {
    DB: env.DB,
    FCM_CLIENT_EMAIL: `test-${++accountNumber}@example.invalid`,
    FCM_PRIVATE_KEY: pem,
    FCM_PROJECT_ID: "test-project",
    FCM_REGISTRATION_KEYS: JSON.stringify({ v1: key1 }),
    FCM_REGISTRATION_KEY_VERSION: "v1",
    REGISTRATION_LIMIT_PREFIX: env.REGISTRATION_LIMIT_PREFIX,
    REGISTRATION_LIMIT_ASN: env.REGISTRATION_LIMIT_ASN,
    REGISTRATION_LIMIT_GLOBAL: env.REGISTRATION_LIMIT_GLOBAL,
  };
  stubFcm();
});

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); });

function accessToken() {
  return Response.json({ access_token: "fake-google-access-token", token_type: "Bearer", expires_in: 3600 });
}

function scheduled() {
  return worker.scheduled(createScheduledController({ cron: "7,37 * * * *", scheduledTime: Date.now() }), testEnv);
}

function signatureSpy() {
  const sign = vi.spyOn(crypto.subtle, "sign");
  return () => sign.mock.calls.filter(([algorithm]) =>
    typeof algorithm !== "string" && algorithm.name === "RSASSA-PKCS1-v1_5").length;
}

function failOAuthStorage(operation: "SELECT" | "INSERT" | "DELETE") {
  const prepare = env.DB.prepare.bind(env.DB);
  return vi.spyOn(env.DB, "prepare").mockImplementation((sql) => {
    if (sql.trimStart().startsWith(operation) && sql.includes("oauth_cache_v2")) {
      throw new Error("fake storage failure containing fake-google-access-token");
    }
    return prepare(sql);
  });
}

function stubFcm(
  reply = (_init: RequestInit) => Response.json({ name: "fake-message-id" }),
  token: () => Response | Promise<Response> = accessToken,
) {
  const fetch = vi.fn(async (url: string, init: RequestInit) => {
    const request = new Request(url, init);
    expect(request.method).toBe("POST");
    expect(request.redirect).toBe("manual");
    if (url === oauth) return token();
    if (url === `https://fcm.googleapis.com/v1/projects/${testEnv.FCM_PROJECT_ID}/messages:send`) return reply(init);
    throw new Error(`Unexpected outbound URL: ${url}`);
  });
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

function handle(method: string, path: string, data?: unknown, token?: string, ip = "192.0.2.1", asn?: number): Promise<Response> {
  const headers = new Headers({ "CF-Connecting-IP": ip });
  if (data !== undefined) headers.set("Content-Type", "application/json");
  if (token !== undefined) headers.set("Authorization", `Bearer ${token}`);
  return worker.fetch(new Request(`https://relay.example.invalid${path}`, {
    method, headers, body: data === undefined ? null : JSON.stringify(data), cf: asn === undefined ? {} : { asn },
  }), testEnv);
}

function postRegistration(ip?: string, asn?: number, token = fcmToken) {
  return handle("POST", "/v1/registrations", { fcm_token: token }, undefined, ip, asn);
}

async function register(token = fcmToken): Promise<{ send_token: string; manage_token: string; registration_id: string }> {
  const response = await postRegistration(undefined, undefined, token);
  expect(response.status).toBe(201);
  expect(response.headers.get("Cache-Control")).toBe("no-store");
  return response.json();
}

function send(token: string, data: unknown = message) {
  return handle("POST", "/v1/send", data, token);
}

async function status(response: Response, code: number, name: string) {
  expect(response.status).toBe(code);
  expect(await response.json()).toEqual({ error: name });
}

describe("push relay", () => {
  it("issues distinct 256-bit credentials and does not store plaintext tokens", async () => {
    const { send_token, manage_token } = await register();
    expect(send_token).toMatch(/^[0-9a-f]{64}$/);
    expect(manage_token).toMatch(/^[0-9a-f]{64}$/);
    expect(send_token).not.toBe(manage_token);
    const row = await env.DB.prepare("SELECT * FROM registrations").first();
    expect(row).toMatchObject({
      send_hash: await hashCapability("send", send_token),
      manage_hash: await hashCapability("manage", manage_token),
    });
    for (const token of [send_token, manage_token, fcmToken]) expect(JSON.stringify(row)).not.toContain(token);
  });

  it("verifies the OAuth assertion, caches the token and forwards unchanged data only", async () => {
    const fetch = stubFcm();
    const { send_token, registration_id } = await register();
    expect(registration_id).toMatch(/^[0-9a-f]{32}$/);
    for (let i = 0; i < 2; i++) {
      const response = await send(send_token);
      expect(response.status).toBe(202);
      expect(await response.json()).toEqual({ status: "accepted" });
    }
    expect(fetch.mock.calls.map(([url]) => url)).toEqual([oauth, fcm, fcm]);
    const form = fetch.mock.calls[0][1].body as URLSearchParams;
    expect(form.get("grant_type")).toBe("urn:ietf:params:oauth:grant-type:jwt-bearer");
    const [header, claims, signature] = form.get("assertion")!.split(".");
    const decodeJson = (value: string) => JSON.parse(new TextDecoder().decode(decodeBase64(value)));
    expect(decodeJson(header)).toEqual({ alg: "RS256", typ: "JWT" });
    const jwt = decodeJson(claims);
    expect(jwt).toMatchObject({ iss: testEnv.FCM_CLIENT_EMAIL, aud: oauth, scope: "https://www.googleapis.com/auth/firebase.messaging" });
    expect(jwt.exp - jwt.iat).toBe(3600);
    expect(await crypto.subtle.verify("RSASSA-PKCS1-v1_5", key.publicKey, decodeBase64(signature), utf8.encode(`${header}.${claims}`))).toBe(true);
    const outbound = fetch.mock.calls[1][1];
    expect(new Headers(outbound.headers).get("Authorization")).toBe("Bearer fake-google-access-token");
    expect(JSON.parse(String(outbound.body))).toEqual({ message: { token: fcmToken, data: { ...message, registration_id }, android: { ttl: "300s", priority: "high" } } });
  });

  it("uses the shared ciphertext without signing again, including after registration key rotation", async () => {
    const { send_token } = await register();
    const signatures = signatureSpy();
    expect((await send(send_token)).status).toBe(202);
    expect(signatures()).toBe(1);
    const stored = await env.DB.prepare("SELECT * FROM oauth_cache_v2").first();
    expect(stored).not.toBeNull();
    expect(JSON.stringify(stored)).not.toContain("fake-google-access-token");
    testEnv.FCM_REGISTRATION_KEYS = JSON.stringify({ v1: key1, v2: key2 });
    testEnv.FCM_REGISTRATION_KEY_VERSION = "v2";
    const hit = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(hit.mock.calls.map(([url]) => url)).toEqual([fcm]);
    expect(signatures()).toBe(1);
    expect(await env.DB.prepare("SELECT * FROM oauth_cache_v2").first()).toEqual(stored);
  });

  it.each(Object.entries({
    ciphertext: "ciphertext = substr(ciphertext, 1, 17) || CASE substr(ciphertext, 18, 1) WHEN 'A' THEN 'B' ELSE 'A' END || substr(ciphertext, 19)",
    revision: "revision = 'tampered'",
    issued: "issued_at = issued_at + 3600",
    expiry: "expires_at = expires_at + 3600",
    blobExpiry: "expires_at = X'0102'",
    textExpiry: "expires_at = 'not a number'",
    extraSeparator: "ciphertext = ciphertext || '.x'",
    oversized: "ciphertext = printf('%05501d', 0)",
  }))("rejects a damaged shared row (%s) and replaces it", async (_name, change) => {
    const { send_token } = await register();
    expect((await send(send_token)).status).toBe(202);
    await env.DB.prepare(`UPDATE oauth_cache_v2 SET ${change}`).run();
    const damaged = await env.DB.prepare("SELECT revision FROM oauth_cache_v2").first("revision");
    const refreshed = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(refreshed.mock.calls.map(([url]) => url)).toEqual([oauth, fcm]);
    expect(await env.DB.prepare("SELECT revision FROM oauth_cache_v2").first("revision")).not.toBe(damaged);
  });

  it.each(["project", "email", "private key"] as const)("isolates mixed configurations changing %s", async (field) => {
    const { send_token } = await register();
    const first = { ...testEnv };
    const second = { ...testEnv };
    if (field === "project") second.FCM_PROJECT_ID = "other-project";
    else if (field === "email") second.FCM_CLIENT_EMAIL = "other@example.invalid";
    else second.FCM_PRIVATE_KEY = rotatedPem;
    const fetch = stubFcm();
    for (const config of [first, second, first, second]) {
      testEnv = config;
      expect((await send(send_token)).status).toBe(202);
    }
    expect(fetch.mock.calls.filter(([url]) => url === oauth)).toHaveLength(2);
    expect(await env.DB.prepare("SELECT count(*) AS n FROM oauth_cache_v2").first("n")).toBe(2);
  });

  it("rejects a valid row copied from another project under the right cache key", async () => {
    const { send_token } = await register();
    expect((await send(send_token)).status).toBe(202);
    const first = await env.DB.prepare("SELECT * FROM oauth_cache_v2").first();
    testEnv.FCM_PROJECT_ID = "other-project";
    expect((await send(send_token)).status).toBe(202);
    await env.DB.prepare(`UPDATE oauth_cache_v2 SET revision = ?, issued_at = ?, expires_at = ?, ciphertext = ?
      WHERE config_id <> ?`).bind(first!.revision, first!.issued_at, first!.expires_at, first!.ciphertext, first!.config_id).run();
    const refreshed = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(refreshed.mock.calls.filter(([url]) => url === oauth)).toHaveLength(1);
  });

  it("refreshes an expired row even if its ciphertext is authentic", async () => {
    const { send_token } = await register();
    const start = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(start);
    expect((await send(send_token)).status).toBe(202);
    clock.mockReturnValue(start + 3_600_000);
    const fetch = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(fetch.mock.calls.map(([url]) => url)).toEqual([oauth, fcm]);
  });

  it.each(["empty", "expiring"] as const)("publishes one shared refresh when concurrent senders see an %s cache", async (state) => {
    const { send_token } = await register();
    if (state === "expiring") {
      const clock = vi.spyOn(Date, "now").mockReturnValue(Date.now());
      const start = Date.now();
      expect((await send(send_token)).status).toBe(202);
      clock.mockReturnValue(start + 3_540_000);
    }
    const firstEntered = Promise.withResolvers<void>();
    const secondEntered = Promise.withResolvers<void>();
    const releaseFirst = Promise.withResolvers<Response>();
    const releaseSecond = Promise.withResolvers<Response>();
    let issues = 0;
    stubFcm(undefined, () => {
      if (++issues === 1) {
        firstEntered.resolve();
        return releaseFirst.promise;
      }
      secondEntered.resolve();
      return releaseSecond.promise;
    });
    const first = send(send_token);
    await firstEntered.promise;
    const second = send(send_token);
    await secondEntered.promise;
    releaseFirst.resolve(accessToken());
    expect((await first).status).toBe(202);
    const published = await env.DB.prepare("SELECT * FROM oauth_cache_v2").first();
    expect(published).not.toBeNull();
    releaseSecond.resolve(accessToken());
    expect((await second).status).toBe(202);
    expect(issues).toBe(2);
    expect(await env.DB.prepare("SELECT * FROM oauth_cache_v2").first()).toEqual(published);
    const hit = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(hit.mock.calls.map(([url]) => url)).toEqual([fcm]);
  });

  it("warms on schedule before senders need to sign, even with sustained traffic", async () => {
    const start = Date.UTC(2026, 11, 1, 12, 7);
    const minute = 60_000;
    const clock = vi.spyOn(Date, "now").mockReturnValue(start);
    const signatures = signatureSpy();
    const { send_token } = await register();
    const fetch = stubFcm();
    await scheduled();
    clock.mockReturnValue(start + 25 * minute - 1);
    await scheduled();
    expect(signatures()).toBe(1);
    clock.mockReturnValue(start + 25 * minute);
    await scheduled();
    expect(signatures()).toBe(2);
    expect(await env.DB.prepare("SELECT issued_at FROM oauth_cache_v2").first("issued_at")).toBe(Date.now());
    const batches = vi.spyOn(env.DB, "batch");
    for (let i = 1; i <= 4; i++) {
      clock.mockReturnValue(start + i * 30 * minute);
      await scheduled();
      const signed = signatures();
      for (const offset of [1, 15, 29]) {
        clock.mockReturnValue(start + (i * 30 + offset) * minute);
        expect((await send(send_token)).status).toBe(202);
      }
      expect(signatures()).toBe(signed);
    }
    expect(signatures()).toBe(5);
    expect(fetch.mock.calls.filter(([url]) => url === fcm)).toHaveLength(12);
    expect(batches).toHaveBeenCalledTimes(2);
  });

  it("logs repeated FCM 401s without deleting or reissuing a young token", async () => {
    const { send_token } = await register();
    const warn = vi.spyOn(console, "warn");
    const fetch = stubFcm(() => new Response(null, { status: 401 }));
    for (let i = 0; i < 3; i++) await status(await send(send_token), 503, "fcm_unavailable");
    expect(fetch.mock.calls.filter(([url]) => url === oauth)).toHaveLength(1);
    expect(warn.mock.calls).toEqual(Array.from({ length: 3 }, () => [JSON.stringify({ event: "fcm_unauthorized" })]));
    expect(await env.DB.prepare("SELECT count(*) AS n FROM oauth_cache_v2").first("n")).toBe(1);
  });

  it("invalidates an older 401 token without deleting a newer generation", async () => {
    const { send_token } = await register();
    const start = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(start);
    expect((await send(send_token)).status).toBe(202);
    clock.mockReturnValue(start + 30 * 60_000);
    const entered = Promise.withResolvers<void>();
    const response = Promise.withResolvers<Response>();
    const ordinaryFetch = globalThis.fetch;
    vi.stubGlobal("fetch", (url: string, init: RequestInit) => {
      if (url === fcm) {
        entered.resolve();
        return response.promise;
      }
      return ordinaryFetch(url, init);
    });
    const sendWithOldToken = send(send_token);
    await entered.promise;
    await scheduled();
    const newer = await env.DB.prepare("SELECT revision FROM oauth_cache_v2").first("revision");
    response.resolve(new Response(null, { status: 401 }));
    await status(await sendWithOldToken, 503, "fcm_unavailable");
    expect(await env.DB.prepare("SELECT revision FROM oauth_cache_v2").first("revision")).toBe(newer);
    clock.mockReturnValue(start + 36 * 60_000);
    stubFcm(() => new Response(null, { status: 401 }));
    await status(await send(send_token), 503, "fcm_unavailable");
    expect(await env.DB.prepare("SELECT revision FROM oauth_cache_v2").first("revision")).toBeNull();
  });

  it("falls back when OAuth cache storage fails and never logs the token or underlying error", async () => {
    const { send_token } = await register();
    const start = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(start);
    const logs = [vi.spyOn(console, "log"), vi.spyOn(console, "warn"), vi.spyOn(console, "error")];
    const fetch = stubFcm();
    let storage = failOAuthStorage("SELECT");
    expect((await send(send_token)).status).toBe(202);
    expect((await send(send_token)).status).toBe(202);
    expect(fetch.mock.calls.map(([url]) => url)).toEqual([oauth, fcm, fcm]);
    testEnv.FCM_PRIVATE_KEY = rotatedPem;
    expect((await send(send_token)).status).toBe(202);
    expect(fetch.mock.calls.filter(([url]) => url === oauth)).toHaveLength(2);
    storage.mockRestore();
    storage = failOAuthStorage("INSERT");
    expect((await send(send_token)).status).toBe(202);
    expect(await env.DB.prepare("SELECT count(*) AS n FROM oauth_cache_v2").first("n")).toBe(0);
    storage.mockRestore();
    expect((await send(send_token)).status).toBe(202);
    clock.mockReturnValue(start + 6 * 60_000);
    failOAuthStorage("DELETE");
    stubFcm(() => new Response(null, { status: 401 }));
    await status(await send(send_token), 503, "fcm_unavailable");
    expect(await env.DB.prepare("SELECT count(*) AS n FROM oauth_cache_v2").first("n")).toBe(1);
    const captured = JSON.stringify(logs.flatMap((log) => log.mock.calls));
    expect(captured).not.toContain("fake-google-access-token");
    for (const operation of ["read", "write", "delete"]) {
      expect(logs[2].mock.calls).toContainEqual([JSON.stringify({ event: "oauth_cache_storage_error", operation })]);
    }
  });

  it("requires the app credential for refresh and allows both parties to revoke their grant", async () => {
    const fetch = stubFcm();
    const first = await register();
    const second = await register();
    const next = { fcm_token: "new-fcm-token" };
    await status(await send(first.manage_token), 401, "invalid_token");
    await status(await handle("PATCH", "/v1/registrations", next, first.send_token), 401, "invalid_token");
    expect((await handle("PATCH", "/v1/registrations", next, first.manage_token)).status).toBe(204);
    expect((await send(first.send_token)).status).toBe(202);
    expect(JSON.parse(String(fetch.mock.calls[1][1].body)).message.token).toBe(next.fcm_token);
    expect((await handle("DELETE", "/v1/registrations", undefined, first.send_token)).status).toBe(204);
    await status(await send(first.send_token), 401, "invalid_token");
    expect((await send(second.send_token)).status).toBe(202);
    expect((await handle("DELETE", "/v1/registrations", undefined, second.manage_token)).status).toBe(204);
    expect((await handle("DELETE", "/v1/registrations", undefined, second.manage_token)).status).toBe(204);
    await status(await send(second.send_token), 401, "invalid_token");
  });

  it("limits concurrent sends per grant atomically and resets in the next minute", async () => {
    const now = Date.UTC(2026, 0, 1, 0, 0, 15);
    const clock = vi.spyOn(Date, "now").mockReturnValue(now);
    const first = await register();
    const other = await register();
    try {
      const responses = await Promise.all(Array.from({ length: 15 }, () => send(first.send_token)));
      expect(responses.filter((response) => response.status === 202)).toHaveLength(10);
      const limited = responses.filter((response) => response.status === 429);
      expect(limited).toHaveLength(5);
      expect(limited[0].headers.get("Retry-After")).toBe("45");
      await status(limited[0], 429, "rate_limited");
      expect((await send(other.send_token)).status).toBe(202);
      clock.mockReturnValue(now + 60_000);
      expect((await send(first.send_token)).status).toBe(202);
    } finally {
      clock.mockRestore();
    }
  });

  it("rejects malformed, noncanonical and oversized inputs before forwarding", async () => {
    const fetch = stubFcm();
    const { send_token } = await register();
    for (const ciphertext of ["", "abc=", "ab", "x", "_-\n"]) {
      await status(await send(send_token, { ciphertext }), 400, "invalid_ciphertext");
    }
    await status(await send(send_token, { ciphertext: "A".repeat(4001) }), 413, "ciphertext_too_large");
    await status(await send(send_token, { ciphertext: "A".repeat(9000) }), 413, "too_large");
    await status(await handle("POST", "/v1/registrations", { fcm_token: "" }), 400, "invalid_fcm_token");
    await status(await handle("POST", "/v1/registrations", { fcm_token: "x".repeat(513) }), 400, "invalid_fcm_token");
    await status(await handle("POST", "/v1/registrations", { fcm_token: "x", auth: "never-forwarded" }), 400, "invalid_fcm_token");
    const streaming = new ReadableStream<Uint8Array>({ start(controller) {
      controller.enqueue(utf8.encode(" ".repeat(5000)));
      controller.enqueue(utf8.encode(" ".repeat(4000)));
      controller.close();
    } });
    const request = new Request("https://relay.example.invalid/v1/send", {
      method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${send_token}` }, body: streaming,
    });
    await status(await worker.fetch(request, testEnv), 413, "too_large");
    expect(fetch).not.toHaveBeenCalled();
    expect((await send(send_token, { ciphertext: "A".repeat(4000) })).status).toBe(202);
  });

  it("deletes only on a typed UNREGISTERED response and retains grants after other errors", async () => {
    const { send_token } = await register();
    stubFcm(() => Response.json({ error: { status: "NOT_FOUND" } }, { status: 404 }));
    await status(await send(send_token), 502, "fcm_rejected");
    stubFcm(() => Response.json({ error: { status: "INVALID_ARGUMENT" } }, { status: 400 }));
    await status(await send(send_token), 502, "fcm_rejected");
    stubFcm(() => new Response(null, { status: 429 }));
    await status(await send(send_token), 503, "fcm_unavailable");
    stubFcm(() => Response.json(invalidFcm, { status: 404 }));
    await status(await send(send_token), 410, "unregistered");
    await status(await send(send_token), 401, "invalid_token");
  });

  it("does not delete a refreshed registration on an old in-flight FCM error", async () => {
    const { send_token, manage_token } = await register();
    let oldRequest!: () => void;
    let allowResponse!: () => void;
    const inFlight = new Promise<void>((resolve) => { oldRequest = resolve; });
    const paused = new Promise<void>((resolve) => { allowResponse = resolve; });
    vi.stubGlobal("fetch", async (url: string) => {
      if (url === oauth) return accessToken();
      if (url !== fcm) throw new Error("unexpected URL");
      oldRequest();
      await paused;
      return Response.json(invalidFcm, { status: 404 });
    });
    const sendResult = send(send_token);
    await inFlight;
    try {
      expect((await handle("PATCH", "/v1/registrations", { fcm_token: "rotated" }, manage_token)).status).toBe(204);
    } finally {
      allowResponse();
    }
    await status(await sendResult, 409, "registration_changed");
    const fetch = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(JSON.parse(String(fetch.mock.calls[0][1].body)).message.token).toBe("rotated");
  });

  it("rejects unknown routes, wrong methods, content types and Bearer formats", async () => {
    await status(await handle("POST", "/missing"), 404, "not_found");
    const method = await handle("GET", "/v1/send");
    expect(method.headers.get("Allow")).toBe("POST");
    await status(method, 405, "method_not_allowed");
    const request = new Request("https://relay.example.invalid/v1/registrations", {
      method: "POST", headers: { "Content-Type": "text/plain" }, body: "invalid",
    });
    await status(await worker.fetch(request, testEnv), 415, "unsupported_media_type");
    for (const authorization of ["Basic " + "a".repeat(64), "Bearer short", "Bearer " + "A".repeat(64)]) {
      const req = new Request("https://relay.example.invalid/v1/send", { method: "POST", headers: { authorization } });
      const response = await worker.fetch(req, testEnv);
      expect(response.headers.get("WWW-Authenticate")).toBe("Bearer");
      await status(response, 401, "invalid_token");
    }
  });

  it("classifies D1 daily row exhaustion separately without leaking query errors", async () => {
    const query = vi.spyOn(env.DB, "prepare");
    for (const [message, detail] of [
      ["D1_ERROR: Your account has exceeded D1's free tier daily row write limit.", "daily_quota"],
      ["D1_ERROR: Exceeded maximum DB size.", "storage_full"],
      ["D1_ERROR: Network connection lost.", "other"],
    ]) {
      query.mockImplementationOnce(() => { throw new Error(message); });
      const response = await send("a".repeat(64));
      expect(response.status).toBe(503);
      expect(response.headers.has("Retry-After")).toBe(detail === "daily_quota");
      expect(await response.json()).toEqual({ error: "storage_unavailable", detail });
    }
  });

  it("enforces atomic IP and global registration budgets without blocking existing sends", async () => {
    const batches = vi.spyOn(env.DB, "batch");
    const existing = await register();
    const attempts = await Promise.all(Array.from({ length: 13 }, () => postRegistration()));
    expect(attempts.filter((response) => response.status === 201)).toHaveLength(9);
    const denied = attempts.filter((response) => response.status === 429);
    expect(denied).toHaveLength(4);
    expect(denied[0].headers.has("Retry-After")).toBe(true);
    await status(denied[0], 429, "registration_limited");
    const writes = await Promise.all(batches.mock.results.map(async ({ value }) =>
      (await value as D1Result[]).reduce((sum, row) => sum + row.meta.rows_written, 0)));
    expect(writes.filter((count) => count === 0)).toHaveLength(4);
    expect(writes.filter((count) => count > 0 && count <= 6)).toHaveLength(10);
    const day = Math.floor(Date.now() / dayMs);
    await env.DB.prepare("UPDATE registration_budgets SET count=999 WHERE day=? AND bucket=''").bind(day).run();
    const lastSlots = await Promise.all([2, 3].map((ip) => postRegistration(`192.0.2.${ip}`)));
    expect(lastSlots.map((response) => response.status).sort()).toEqual([201, 429]);
    expect((await send(existing.send_token)).status).toBe(202);
    expect((await handle("PATCH", "/v1/registrations", { fcm_token: "update" }, existing.manage_token)).status).toBe(204);
    expect(await env.DB.prepare("SELECT count FROM registration_budgets WHERE day=? AND bucket='' ")
      .bind(day).first("count")).toBe(1000);
    vi.spyOn(Date, "now").mockReturnValue((day + 1) * dayMs);
    await register();
  });

  it("uses configured limits and logs only the blocking scope, broadest first", async () => {
    testEnv.REGISTRATION_LIMIT_PREFIX = 1;
    testEnv.REGISTRATION_LIMIT_ASN = 2;
    testEnv.REGISTRATION_LIMIT_GLOBAL = 3;
    const log = vi.spyOn(console, "log").mockImplementation(() => {});
    expect((await postRegistration("192.0.2.1", 64496)).status).toBe(201);
    await status(await postRegistration("192.0.2.1", 64496), 429, "registration_limited");
    expect((await postRegistration("192.0.2.2", 64496)).status).toBe(201);
    await status(await postRegistration("192.0.2.2", 64496), 429, "registration_limited");
    expect((await postRegistration("192.0.2.3", 64497)).status).toBe(201);
    await status(await postRegistration("192.0.2.3", 64496), 429, "registration_limited");
    expect(log.mock.calls).toEqual(["prefix", "asn", "global"].map((scope) =>
      [JSON.stringify({ event: "registration_limited", scope })]));
  });

  it("uses safe defaults and warns once on first invocation for invalid or missing limits", async () => {
    Reflect.set(testEnv, "REGISTRATION_LIMIT_PREFIX", "10");
    Reflect.deleteProperty(testEnv, "REGISTRATION_LIMIT_ASN");
    testEnv.REGISTRATION_LIMIT_GLOBAL = 2001;
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    await status(await handle("GET", "/missing"), 404, "not_found");
    const day = Math.floor(Date.now() / dayMs);
    await env.DB.prepare("INSERT INTO registration_budgets (day, bucket, count) VALUES (?, '', 999)").bind(day).run();
    expect((await postRegistration()).status).toBe(201);
    await status(await postRegistration(), 429, "registration_limited");
    expect(warn.mock.calls).toEqual(Object.entries({ prefix: 10, asn: 50, global: 1000 }).map(([scope, fallback]) =>
      [JSON.stringify({ event: "invalid_registration_limit", scope, fallback })]));
  });

  it("limits all IPv6 spellings and interface IDs in one /64 together", async () => {
    const attempts = Array.from({ length: 8 }, (_, i) => `2001:DB8::${i + 1}`);
    attempts.push("2001:0db8:0000:0000:0000:ABCD:12:3456", "2001:db8:0:0:0:1:0:1");
    for (const address of attempts) expect((await postRegistration(address)).status).toBe(201);
    await status(await postRegistration("2001:db8:0:0:beef::"), 429, "registration_limited");
    expect((await postRegistration("2001:db8:0:1::1")).status).toBe(201);
  });

  it("keeps IPv4 /32 buckets and groups the two mapped IPv6 spellings into IPv4", async () => {
    for (let i = 0; i < 9; i++) expect((await postRegistration("192.0.2.1")).status).toBe(201);
    expect((await postRegistration("::FFFF:192.0.2.1")).status).toBe(201);
    await status(await postRegistration("0:0:0:0:0:ffff:c000:0201"), 429, "registration_limited");
    expect((await postRegistration("192.0.2.2")).status).toBe(201);
  });

  it("uses one fallback prefix bucket for missing or invalid IP addresses", async () => {
    for (let i = 0; i < 9; i++) expect((await postRegistration("")).status).toBe(201);
    expect((await postRegistration("2001:db8:::2")).status).toBe(201);
    await status(await postRegistration("192.0.2.256"), 429, "registration_limited");
  });

  it("enforces an atomic daily ASN budget across prefixes and bounds unknown ASNs", async () => {
    const now = Date.UTC(2026, 0, 1, 23, 59, 55);
    const clock = vi.spyOn(Date, "now").mockReturnValue(now);
    const day = Math.floor(now / dayMs);
    await env.DB.batch(["asn:64496", "asn:unknown"].map((bucket) =>
      env.DB.prepare("INSERT INTO registration_budgets (day, bucket, count) VALUES (?, ?, 49)").bind(day, bucket)));
    const batches = vi.spyOn(env.DB, "batch");
    for (const asns of [[64496, 64496], [undefined, 0]]) {
      const attempts = await Promise.all(asns.map((asn, i) => postRegistration(`198.51.100.${i + 1}`, asn)));
      expect(attempts.map(({ status }) => status).sort()).toEqual([201, 429]);
      const limited = attempts.find(({ status }) => status === 429)!;
      expect(limited.headers.get("Retry-After")).toBe("5");
      await status(limited, 429, "registration_limited");
    }
    const writes = await Promise.all(batches.mock.results.map(async ({ value }) =>
      (await value as D1Result[]).reduce((sum, row) => sum + row.meta.rows_written, 0)));
    expect(writes.filter((count) => count === 0)).toHaveLength(2);
    expect(writes.filter((count) => count > 0 && count <= 6)).toHaveLength(2);
    expect((await postRegistration("192.0.2.1", 64497)).status).toBe(201);
    clock.mockReturnValue((day + 1) * dayMs);
    expect((await postRegistration("192.0.2.1", 64496)).status).toBe(201);
    expect((await postRegistration("192.0.2.1")).status).toBe(201);
  });

  it("expires unseen and idle registrations, preserves used grants and purges old admission counters", async () => {
    const base = Date.UTC(2026, 0, 1);
    const clock = vi.spyOn(Date, "now").mockReturnValue(base);
    const never = await register();
    const seen = await register();
    const active = await register();
    const stale = await register();
    expect((await send(seen.send_token)).status).toBe(202);
    expect((await send(active.send_token)).status).toBe(202);
    expect((await send(stale.send_token)).status).toBe(202);
    clock.mockReturnValue(base + 2 * dayMs);
    for (const grant of [never, seen]) {
      expect((await handle("PATCH", "/v1/registrations", { fcm_token: "update" }, grant.manage_token)).status).toBe(204);
    }
    clock.mockReturnValue(base + 3 * dayMs);
    await status(await send(never.send_token), 401, "invalid_token");
    expect((await send(active.send_token)).status).toBe(202);
    clock.mockReturnValue(base + 3 * dayMs + 7 * 60_000);
    await scheduled();
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM registrations").first("n")).toBe(3);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM registration_budgets").first("n")).toBe(0);
    clock.mockReturnValue(base + 90 * dayMs + 7 * 60_000);
    await scheduled();
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM registrations").first("n")).toBe(2);
    await status(await send(stale.send_token), 401, "invalid_token");
    expect((await send(seen.send_token)).status).toBe(202);
    expect((await send(active.send_token)).status).toBe(202);
  });

  it("authenticates ciphertext against its grant, and supports rolling the keyring", async () => {
    const first = await register();
    const other = await register();
    const firstHash = await hashCapability("send", first.send_token);
    const otherHash = await hashCapability("send", other.send_token);
    const encrypted = await env.DB.prepare("SELECT fcm_ciphertext FROM registrations WHERE send_hash=?")
      .bind(otherHash).first("fcm_ciphertext");
    await env.DB.prepare("UPDATE registrations SET fcm_ciphertext=?1 WHERE send_hash=?2").bind(encrypted, firstHash).run();
    await status(await send(first.send_token), 500, "internal_error");
    expect(await env.DB.prepare("SELECT minute_count FROM registrations WHERE send_hash=?")
      .bind(firstHash).first("minute_count")).toBe(1);
    testEnv.FCM_REGISTRATION_KEYS = JSON.stringify({ v1: key1, v2: key2 });
    testEnv.FCM_REGISTRATION_KEY_VERSION = "v2";
    expect((await send(other.send_token)).status).toBe(202);
    expect((await handle("PATCH", "/v1/registrations", { fcm_token: "renewed" }, first.manage_token)).status).toBe(204);
    testEnv.FCM_REGISTRATION_KEYS = JSON.stringify({ v2: key2 });
    await status(await send(other.send_token), 500, "internal_error");
    expect(await env.DB.prepare("SELECT minute_count FROM registrations WHERE send_hash=?")
      .bind(otherHash).first("minute_count")).toBe(2);
    expect((await send(first.send_token)).status).toBe(202);
  });

  it("maps permanent configuration and OAuth errors to 500 and clamps OAuth cache age", async () => {
    const { send_token } = await register();
    const project = testEnv.FCM_PROJECT_ID;
    const fail = stubFcm(undefined, () => Response.json({ error: "invalid_grant" }, { status: 400 }));
    Reflect.deleteProperty(testEnv, "FCM_PROJECT_ID");
    await status(await send(send_token), 500, "fcm_configuration_error");
    testEnv.FCM_PROJECT_ID = "replace-with-firebase-project-id";
    await status(await send(send_token), 500, "fcm_configuration_error");
    expect(fail).not.toHaveBeenCalled();
    testEnv.FCM_PROJECT_ID = project;
    await status(await send(send_token), 500, "fcm_configuration_error");
    expect(fail.mock.calls.map(([url]) => url)).toEqual([oauth]);
    const start = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(start);
    const success = stubFcm(undefined, () => Response.json({ access_token: "fake", expires_in: 7200, token_type: "Bearer" }));
    expect((await send(send_token)).status).toBe(202);
    clock.mockReturnValue(start + 3_539_999);
    expect((await send(send_token)).status).toBe(202);
    clock.mockReturnValue(start + 3_540_000);
    expect((await send(send_token)).status).toBe(202);
    expect(success.mock.calls.map(([url]) => url)).toEqual([oauth, fcm, fcm, oauth, fcm]);
  });

  it("maps plain 404, forwards Retry-After, handles timeout and deletes only explicit invalid tokens", async () => {
    const { send_token } = await register();
    stubFcm(() => new Response("missing", { status: 404 }));
    await status(await send(send_token), 502, "fcm_rejected");
    for (const retryAfter of ["65", "Wed, 09 Dec 2026 12:00:00 GMT"]) {
      stubFcm(() => new Response(null, { status: 429, headers: { "Retry-After": retryAfter } }));
      const limited = await send(send_token);
      expect(limited.headers.get("Retry-After")).toBe(retryAfter);
      await status(limited, 503, "fcm_unavailable");
    }
    const timer = vi.spyOn(AbortSignal, "timeout").mockImplementation(() => AbortSignal.abort(new DOMException("timeout", "TimeoutError")));
    stubFcm((init) => { init.signal?.throwIfAborted(); throw new Error("expected a timeout signal"); });
    await status(await send(send_token), 503, "fcm_unavailable");
    expect(timer).toHaveBeenCalledWith(5000);
    timer.mockRestore();
    const invalidToken = (message: string) => Response.json({ error: { message, details: [{
      "@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", errorCode: "INVALID_ARGUMENT",
    }] } }, { status: 400 });
    stubFcm(() => invalidToken("Generic FCM invalid argument"));
    await status(await send(send_token), 502, "fcm_rejected");
    stubFcm(() => invalidToken("The registration token is not a valid FCM registration token"));
    await status(await send(send_token), 410, "invalid_registration");
    await status(await send(send_token), 401, "invalid_token");
  });

  it.each([
    ["3xx", () => Response.redirect("https://redirect.example.invalid/", 307)],
    ["opaque redirect", () => Object.defineProperty(new Response(null), "type", { value: "opaqueredirect" })],
  ] as const)("rejects a %s from OAuth or FCM without following it or revoking the registration", async (_kind, redirect) => {
    const { send_token } = await register();
    const oauthRedirect = stubFcm(undefined, redirect);
    await status(await send(send_token), 503, "fcm_unavailable");
    expect(oauthRedirect.mock.calls.map(([url]) => url)).toEqual([oauth]);

    const fcmRedirect = stubFcm(redirect);
    await status(await send(send_token), 502, "fcm_rejected");
    expect(fcmRedirect.mock.calls.map(([url]) => url)).toEqual([oauth, fcm]);

    const recovered = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(recovered.mock.calls.map(([url]) => url)).toEqual([fcm]);
  });

  it("fails without sending on OAuth errors, and reuses a fresh token after an isolated FCM 401", async () => {
    const { send_token } = await register();
    const unavailable = stubFcm(undefined, () => new Response(null, { status: 503 }));
    await status(await send(send_token), 503, "fcm_unavailable");
    expect(unavailable.mock.calls.map(([url]) => url)).toEqual([oauth]);
    const authFailure = stubFcm(() => new Response(null, { status: 401 }));
    await status(await send(send_token), 503, "fcm_unavailable");
    expect(authFailure.mock.calls.map(([url]) => url)).toEqual([oauth, fcm]);
    const recovered = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(recovered.mock.calls.map(([url]) => url)).toEqual([fcm]);
  });
});
