import { defineConfig } from 'vite';
import { dedupeGhosttyWasm, precompressAssets } from './vite-assets.mjs';

export default defineConfig({
  plugins: [dedupeGhosttyWasm(), precompressAssets()],
  build: {
    license: { fileName: 'BUNDLED-NPM-LICENSES.md' },
  },
});
