// Standalone loopback integration. No Cloudflare account or external FCM requests.
import { spawn } from 'node:child_process';
import { generateKeyPairSync } from 'node:crypto';
import { readdir, readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { Miniflare, Response } from 'miniflare';

const repo = fileURLToPath(new URL('../../', import.meta.url));
const { privateKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
const workerEntry = fileURLToPath(new URL('../src/index.ts', import.meta.url));
const { outputFiles: [bundle] } = await build({
  stdin: { resolveDir: repo, contents: `
    import worker from ${JSON.stringify(workerEntry)};
    let message;
    globalThis.fetch = async (url, init) => {
      if (init.method === 'POST' && url === 'https://oauth2.googleapis.com/token') {
        return Response.json({ access_token: 'synthetic-access-token', token_type: 'Bearer', expires_in: 3600 });
      }
      if (init.method === 'POST' && url === 'https://fcm.googleapis.com/v1/projects/test-project/messages:send') {
        message = JSON.parse(init.body);
        return Response.json({ name: 'synthetic-message' });
      }
      throw new Error('Unexpected outbound request');
    };
    export default {
      fetch(request, env, ctx) {
        if (new URL(request.url).pathname === '/__test_message') {
          return Response.json(message ?? null, { status: message ? 200 : 404 });
        }
        return worker.fetch(request, env, ctx);
      },
    };
  ` },
  bundle: true, write: false, format: 'esm',
});
const values = {
  FCM_CLIENT_EMAIL: 'gateway-test@example.invalid',
  FCM_PRIVATE_KEY: privateKey.export({ type: 'pkcs8', format: 'pem' }),
  FCM_PROJECT_ID: 'test-project',
  FCM_REGISTRATION_KEYS: JSON.stringify({ v1: '01'.repeat(32) }),
  FCM_REGISTRATION_KEY_VERSION: 'v1',
  REGISTRATION_LIMIT_PREFIX: 10, REGISTRATION_LIMIT_ASN: 50, REGISTRATION_LIMIT_GLOBAL: 1000,
};
const worker = new Miniflare({
  host: '127.0.0.1', port: 0, cf: false, telemetry: { enabled: false },
  workers: [{
    config: {
      name: 'beardr-local-test', compatibilityDate: '2026-12-06',
      manifest: { mainModule: 'main.js', modules: { 'main.js': { type: 'esm', contents: bundle.text } } },
      env: {
        DB: { type: 'd1', id: 'beardr-local-test' },
        ...Object.fromEntries(Object.entries(values).map(([key, value]) => [key, { type: 'json', value }])),
      },
    },
    dev: { outboundService: { type: 'fetcher', handler: () => new Response(null, { status: 404 }) } },
  }],
});
try {
  const db = await worker.getD1Database('DB');
  const migrationFiles = await readdir(new URL('../migrations/', import.meta.url));
  for (const file of migrationFiles.filter(name => name.endsWith('.sql')).sort()) {
    const sql = await readFile(new URL(`../migrations/${file}`, import.meta.url), 'utf8');
    await db.batch(sql.split(';').map(part => part.trim()).filter(Boolean).map(part => db.prepare(part)));
  }
  const url = (await worker.ready).origin;
  const code = await new Promise((resolve, reject) => {
    const child = spawn('cargo', ['test', '--locked', '-p', 'beardr-gateway', 'local_worker_relay_registration_send_and_delete', '--', '--ignored'], {
      cwd: repo, env: { ...process.env, BEARDR_TEST_LOCAL_PUSH_WORKER: url }, stdio: 'inherit',
    });
    child.once('exit', code => resolve(code ?? 1));
    child.once('error', reject);
  });
  process.exitCode = code;
} finally {
  await worker.dispose();
}
