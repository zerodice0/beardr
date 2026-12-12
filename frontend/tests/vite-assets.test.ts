import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { brotliDecompressSync, gunzipSync } from 'node:zlib';
import { dedupeGhosttyWasm, precompressAssets } from '../vite-assets.mjs';

const loader = '/app/node_modules/@zerodice0/ghostty-web/dist/ghostty-web.js';
const inline = 'AGFzbQEAAAABgwMy+/=';

test('the packaged loader keeps one wasm: the inline copy becomes the emitted asset URL', () => {
  const plugin = dedupeGhosttyWasm();
  const code = `const I = new URL("data:application/wasm;base64,${inline}", self.location), g = [];`;
  const out = plugin.transform!(code, loader);
  assert.ok(out);
  assert.match(out.code, /^import __beardrGhosttyWasmUrl from '\.\.\/ghostty-vt\.wasm\?url';\n/);
  assert.ok(out.code.includes('new URL(__beardrGhosttyWasmUrl, self.location)'));
  assert.ok(!out.code.includes('data:application/wasm'));
  // Another build of the same loader with different quoting or a query string.
  assert.ok(plugin.transform!(`new URL('data:application/wasm;base64,${inline}')`, `${loader}?v=1`));
  assert.ok(plugin.transform!(`new URL(\`data:application/wasm;base64,${inline}\`)`, loader.replaceAll('/', '\\')));
});

test('a loader without an inline copy and other modules are left alone', () => {
  const plugin = dedupeGhosttyWasm();
  assert.equal(plugin.transform!('const url = "./ghostty-vt.wasm";', loader), null);
  assert.equal(plugin.transform!(`"data:application/wasm;base64,${inline}"`, '/app/src/main.ts'), null);
});

test('an inline wasm that survives the build fails it', () => {
  const plugin = dedupeGhosttyWasm();
  const error = (message: string): never => {
    throw new Error(message);
  };
  const run = (code: string) =>
    plugin.generateBundle!.call({ error }, {}, { 'assets/index-a.js': { type: 'chunk', code } });
  run('console.log("ok")');
  assert.throws(() => run(`"data:application/wasm;base64,${inline}"`), /inline WebAssembly/);
});

test('compressible assets get smaller br and gz siblings and the rest are skipped', () => {
  const dir = mkdtempSync(join(tmpdir(), 'beardr-precompress-'));
  try {
    mkdirSync(join(dir, 'assets'));
    const text = Buffer.from('const a = 1;\n'.repeat(500));
    writeFileSync(join(dir, 'assets/index-abc.js'), text);
    writeFileSync(join(dir, 'assets/app.wasm'), Buffer.alloc(4096, 7));
    writeFileSync(join(dir, 'index.html'), text);
    writeFileSync(join(dir, 'assets/font.woff2'), text);
    writeFileSync(join(dir, 'assets/tiny.js'), 'x');
    precompressAssets().writeBundle!({ dir });
    const files = readdirSync(join(dir, 'assets')).sort();
    assert.deepEqual(files, ['app.wasm', 'app.wasm.br', 'app.wasm.gz', 'font.woff2', 'index-abc.js', 'index-abc.js.br', 'index-abc.js.gz', 'tiny.js']);
    assert.ok(readdirSync(dir).every((name) => !name.startsWith('index.html.')));
    assert.deepEqual(brotliDecompressSync(readFileSync(join(dir, 'assets/index-abc.js.br'))), text);
    assert.deepEqual(gunzipSync(readFileSync(join(dir, 'assets/index-abc.js.gz'))), text);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
