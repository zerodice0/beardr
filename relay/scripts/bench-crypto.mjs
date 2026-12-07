import { generateKeyPairSync } from "node:crypto";
import { cpuUsage } from "node:process";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const { outputFiles: [bundle] } = await build({
  entryPoints: [fileURLToPath(new URL("../src/fcm.ts", import.meta.url))],
  bundle: true, write: false, platform: "node", format: "esm",
});
const { signAssertion, deliverFcm } = await import(`data:text/javascript;base64,${Buffer.from(bundle.contents).toString("base64")}`);
const { privateKey } = generateKeyPairSync("rsa", {
  modulusLength: 2048,
  privateKeyEncoding: { type: "pkcs8", format: "pem" },
  publicKeyEncoding: { type: "spki", format: "pem" },
});
const env = {
  FCM_CLIENT_EMAIL: "bench@example.invalid", FCM_PROJECT_ID: "bench-project", FCM_PRIVATE_KEY: privateKey,
  FCM_REGISTRATION_KEYS: JSON.stringify({ v1: "01".repeat(32) }), FCM_REGISTRATION_KEY_VERSION: "v1",
};
const now = Date.now();
const samples = 100;
let oauthCalls = 0;
const originalFetch = globalThis.fetch;

async function time(action) {
  const cpu = cpuUsage();
  const start = performance.now();
  await action();
  const wall = performance.now() - start;
  const { user, system } = cpuUsage(cpu);
  return { cpu: (user + system) / 1000, wall };
}

function stats(rows) {
  const result = {};
  for (const key of ["cpu", "wall"]) {
    const ordered = rows.map((row) => row[key]).sort((a, b) => a - b);
    const ms = (value) => Number(value.toFixed(3));
    result[key] = {
      first: ms(rows[0][key]), p50: ms(ordered[Math.ceil(rows.length * 0.5) - 1]),
      p95: ms(ordered[Math.ceil(rows.length * 0.95) - 1]), max: ms(ordered.at(-1)),
    };
  }
  return result;
}

if (process.argv[2] === "sign") {
  const sign = [];
  for (let i = 0; i < samples; i++) {
    sign.push(await time(() => signAssertion(env.FCM_CLIENT_EMAIL, privateKey, now)));
  }
  console.log(JSON.stringify({ unit: "ms", samples, importAndSign: stats(sign) }, null, 2));
} else if (process.argv[2] === "forward") {
  // This measures the application path, not D1 or deployed Worker CPU.
  let row;
  const db = {
    prepare(sql) {
      if (sql.trimStart().startsWith("SELECT")) return { bind: () => ({ first: async () => row ?? null }) };
      if (!sql.trimStart().startsWith("INSERT")) throw new Error("Unexpected cache write");
      return { bind: (config_id, revision, issued_at, expires_at, ciphertext) => ({ run: async () => {
        if (row) return { meta: { changes: 0 } };
        row = { config_id, revision, issued_at, expires_at, ciphertext };
        return { meta: { changes: 1 } };
      } }) };
    },
  };
  const account = { ...env, DB: db };
  const originalLog = console.log;
  const cold = [];
  const cached = [];
  try {
    console.log = () => {}; // Omit synthetic refresh events from the benchmark output.
    globalThis.fetch = async (url) => {
      if (url === "https://oauth2.googleapis.com/token") {
        oauthCalls++;
        return Response.json({ access_token: "bench-token", token_type: "Bearer", expires_in: 3600 });
      }
      if (url === "https://fcm.googleapis.com/v1/projects/bench-project/messages:send") {
        return Response.json({ name: "bench-message" });
      }
      throw new Error("Unexpected destination");
    };
    async function forward(account) {
      const result = await deliverFcm(account, "test-registration", "A".repeat(4000), "a".repeat(32));
      if (result.kind !== "accepted") throw new Error("Benchmark failed");
    }
    for (let i = 0; i < samples; i++) {
      row = undefined;
      cold.push(await time(() => forward(account)));
      cached.push(await time(() => forward(account)));
    }
    if (oauthCalls !== samples) throw new Error("Expected one OAuth request per cold sample");
  } finally {
    globalThis.fetch = originalFetch;
    console.log = originalLog;
  }
  console.log(JSON.stringify({ unit: "ms", samples, oauthCalls, coldFcm: stats(cold), cachedFcm: stats(cached) }, null, 2));
} else {
  throw new Error("Expected sign or forward mode");
}
