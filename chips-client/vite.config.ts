import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import path from 'path';

export default defineConfig({
  // Served under /chips/ on swimchain.io; set the base so assets resolve there.
  base: '/chips/',
  plugins: [
    react({
      // Keep React Fast Refresh OFF the linked `file:../swimchain-*` packages.
      //
      // They ship pre-compiled .js that still contains jsx() calls, so
      // plugin-react matches them and prepends an UNCONDITIONAL
      // `import * as RefreshRuntime from "/@react-refresh"`. Its own body is
      // guarded by an `inWebWorker` check, but the import is not — and the
      // refresh runtime touches bare `window` at module scope. Any Web Worker
      // that imports `@swimchain/react` (actionPow.worker.ts does, for
      // `computePow`) therefore dies on load in dev with
      // "ReferenceError: window is not defined", which surfaces as a bare
      // worker.onerror with no usable stack. Dev-only — a production build has
      // no refresh runtime at all — but it makes `npm run dev` unable to mine a
      // single action PoW, i.e. unable to create a table or bank a chip.
      //
      // These are dependencies, not source: they should never have been in the
      // Fast Refresh graph in the first place.
      exclude: [/swimchain-react[\\/]dist[\\/]/, /swimchain-js[\\/]dist[\\/]/],
    }),
  ],
  resolve: {
    alias: { '@': path.resolve(__dirname, './src') },
    // The linked `@swimchain/react` folder imports these. Look them up from
    // here: a clean checkout (CI) has no node_modules beside that folder.
    dedupe: ['@swimchain/core', '@noble/ciphers', '@noble/curves', '@noble/hashes', 'hash-wasm'],
  },
  optimizeDeps: {
    exclude: ['@swimchain/core', '@swimchain/react'],
  },
  build: {
    target: 'esnext',
    sourcemap: false,
  },
  server: {
    port: 5185,
    strictPort: false,
    // `@swimchain/core` is a `file:../swimchain-js` dependency, and its WASM
    // binary is loaded by a RAW fetch (WebAssembly.instantiateStreaming inside
    // pkg/swimchain_wasm.js), not by an import Vite rewrites. Vite's default
    // fs.allow is just this package's root — it only widens to the workspace
    // root when it finds a lockfile above, and this repo .gitignores
    // package-lock.json, so in a clean checkout there is none. The result is a
    // 403 on the .wasm and a dev server that renders SwimchainProvider's
    // loading fallback forever with nothing in the console. Dev-only; the
    // production build inlines the asset and never goes near this.
    fs: { allow: [path.resolve(__dirname, '..')] },
    headers: {
      // Required for WASM (SharedArrayBuffer) used by Argon2id PoW
      'Cross-Origin-Opener-Policy': 'same-origin',
      'Cross-Origin-Embedder-Policy': 'require-corp',
    },
  },
  worker: { format: 'es' },
});
