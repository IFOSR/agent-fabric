import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

declare const process: { env: Record<string, string | undefined> };

// Build-time assembly only: each delivered application contains one adapter.
const vertical = process.env.AF_VERTICAL || 'credit';
if (!['credit', 'generic'].includes(vertical)) throw new Error(`Unknown AF_VERTICAL: ${vertical}`);

export default defineConfig({
  resolve: { alias: { '@af/domain-adapter': new URL(`./src/verticals/${vertical}/index.ts`, import.meta.url).pathname } },
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:8787',
        changeOrigin: false,
      },
    },
  },
});
