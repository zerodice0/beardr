import { applyD1Migrations, type D1Migration } from "cloudflare:test";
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
let accountNumber = 0;

beforeAll(async () => {
  await applyD1Migrations(env.DB, env.TEST_MIGRATIONS);
  const generated = await crypto.subtle.generateKey({
    name: "RSASSA-PKCS1-v1_5", hash: "SHA-256", modulusLength: 2048,
    publicExponent: new Uint8Array([1, 0, 1]),
  }, true, ["sign", "verify"]);
  if (!("privateKey" in generated)) throw new Error("Expected RSA key pair");
  key = generated;
  const pkcs8 = await crypto.subtle.exportKey("pkcs8", key.privateKey);
  if (!(pkcs8 instanceof ArrayBuffer)) throw new Error("Expected PKCS#8 bytes");
  const privateKey = new Uint8Array(pkcs8);
  pem = `-----BEGIN PRIVATE KEY-----\n${btoa(String.fromCharCode(...privateKey))}\n-----END PRIVATE KEY-----\n`;
});

beforeEach(async () => {
  await env.DB.prepare("DELETE FROM registrations").run();
  testEnv = {
    DB: env.DB,
    FCM_CLIENT_EMAIL: `test-${++accountNumber}@example.invalid`,
    FCM_PRIVATE_KEY: pem,
    FCM_PROJECT_ID: "test-project",
    FCM_REGISTRATION_KEY: "01".repeat(32),
  };
  stubFcm();
});

afterEach(() => vi.unstubAllGlobals());

function accessToken() {
  return Response.json({ access_token: "fake-google-access-token", token_type: "Bearer", expires_in: 3600 });
}

function stubFcm(reply = (_init: RequestInit) => Response.json({ name: "fake-message-id" }), token = accessToken) {
  const fetch = vi.fn(async (url: string, init: RequestInit) => {
    expect(init.method).toBe("POST");
    expect(init.redirect).toBe("error");
    if (url === oauth) return token();
    if (url === fcm) return reply(init);
    throw new Error(`Unexpected outbound URL: ${url}`);
  });
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

function handle(method: string, path: string, data?: unknown, token?: string): Promise<Response> {
  const headers = new Headers();
  if (data !== undefined) headers.set("Content-Type", "application/json");
  if (token !== undefined) headers.set("Authorization", `Bearer ${token}`);
  return worker.fetch(new Request(`https://relay.example.invalid${path}`, {
    method, headers, body: data === undefined ? null : JSON.stringify(data),
  }), testEnv);
}

async function register(token = fcmToken): Promise<{ send_token: string; manage_token: string }> {
  const response = await handle("POST", "/v1/registrations", { fcm_token: token });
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
    const { send_token } = await register();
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
    expect(JSON.parse(String(outbound.body))).toEqual({ message: { token: fcmToken, data: message, android: { ttl: "300s" } } });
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
    const first = await register();
    const other = await register();
    const now = Date.UTC(2026, 0, 1, 0, 0, 15);
    const clock = vi.spyOn(Date, "now").mockReturnValue(now);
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

  it("fails without sending on OAuth errors, and remints after FCM rejects the cached token", async () => {
    const { send_token } = await register();
    const unavailable = stubFcm(undefined, () => new Response(null, { status: 503 }));
    await status(await send(send_token), 503, "fcm_unavailable");
    expect(unavailable.mock.calls.map(([url]) => url)).toEqual([oauth]);
    const authFailure = stubFcm(() => new Response(null, { status: 401 }));
    await status(await send(send_token), 503, "fcm_unavailable");
    expect(authFailure.mock.calls.map(([url]) => url)).toEqual([oauth, fcm]);
    const recovered = stubFcm();
    expect((await send(send_token)).status).toBe(202);
    expect(recovered.mock.calls.map(([url]) => url)).toEqual([oauth, fcm]);
  });
});
