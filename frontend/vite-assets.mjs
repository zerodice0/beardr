import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, extname } from 'node:path';
import { brotliCompressSync, constants, gzipSync } from 'node:zlib';

// The extensions the gateway serves with a precompressed sibling. Keep this in
// step with `is_compressible` in crates/beardr-gateway/src/web/static_encoding.rs.
// index.html is rewritten on every request, and woff2 and png are already
// compressed.
const COMPRESSIBLE = new Set(['.js', '.mjs', '.css', '.wasm', '.svg', '.json', '.webmanifest']);

const GHOSTTY_LOADER = /[\\/]@zerodice0[\\/]ghostty-web[\\/]dist[\\/][^\\/]+\.js$/;
const INLINE_WASM = /(["'`])data:application\/wasm;base64,[A-Za-z0-9+/=]*\1/g;
const WASM_IMPORT = '__beardrGhosttyWasmUrl';

/**
 * Replaces the base64 copy of ghostty-vt.wasm that the npm package's default
 * loader carries with the URL of the emitted wasm asset. The page already
 * loads that asset through `Ghostty.load(url)`, so the bundle ships the module
 * once. A package build without the inline copy is left untouched, and a build
 * that still contains an inline wasm literal after this step fails.
 */
export function dedupeGhosttyWasm() {
  return {
    name: 'beardr-dedupe-ghostty-wasm',
    enforce: 'pre',
    apply: 'build',
    transform(code, id) {
      const file = id.split('?')[0];
      if (!GHOSTTY_LOADER.test(file) || !code.includes('data:application/wasm')) return null;
      let replaced = 0;
      const next = code.replace(INLINE_WASM, () => {
        replaced += 1;
        return WASM_IMPORT;
      });
      if (replaced === 0) return null;
      // The package keeps the module at its root, next to dist/.
      return {
        code: `import ${WASM_IMPORT} from '../ghostty-vt.wasm?url';\n${next}`,
        map: null,
      };
    },
    generateBundle(_options, bundle) {
      for (const [name, item] of Object.entries(bundle)) {
        if (item.type === 'chunk' && item.code.includes('data:application/wasm')) {
          this.error(`${name} still embeds an inline WebAssembly module; update dedupeGhosttyWasm for the new package loader.`);
        }
      }
    },
  };
}

function* walk(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) yield* walk(path);
    else if (entry.isFile()) yield path;
  }
}

export function compressBuffer(source) {
  const brotli = brotliCompressSync(source, {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: constants.BROTLI_MAX_QUALITY,
      [constants.BROTLI_PARAM_SIZE_HINT]: source.length,
    },
  });
  const gzip = gzipSync(source, { level: constants.Z_BEST_COMPRESSION });
  return { br: brotli, gz: gzip };
}

/**
 * Writes `.br` and `.gz` siblings next to compressible files in the output
 * directory, keeping a sibling only when it is smaller than the original. The
 * gateway picks one by Accept-Encoding and serves the original otherwise.
 */
export function precompressAssets() {
  return {
    name: 'beardr-precompress-assets',
    apply: 'build',
    writeBundle(options) {
      if (!options.dir) return;
      for (const path of walk(options.dir)) {
        if (!COMPRESSIBLE.has(extname(path))) continue;
        const source = readFileSync(path);
        if (source.length === 0) continue;
        const { br, gz } = compressBuffer(source);
        if (br.length < source.length) writeFileSync(`${path}.br`, br);
        if (gz.length < source.length) writeFileSync(`${path}.gz`, gz);
      }
    },
  };
}

