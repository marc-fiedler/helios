// @ai-purpose: Vite build config for the Helios SPA.
// @ai-context: Builds into web/dist, which the Rust server serves (HELIOS_SPA_DIR). In `npm run dev`
//   backend paths are proxied to the local Helios server on :8440. `@` resolves to `src/`.
import { fileURLToPath, URL } from 'node:url';
import { defineConfig } from 'vite';
import vue from '@vitejs/plugin-vue';
import tailwindcss from '@tailwindcss/vite';

const backend = process.env.HELIOS_URL || 'http://127.0.0.1:8440';

export default defineConfig({
  plugins: [vue(), tailwindcss()],
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  build: { outDir: 'dist', emptyOutDir: true },
  server: {
    proxy: { '/api': backend, '/v1': backend, '/health': backend, '/openapi.json': backend, '/swagger-ui': backend },
  },
});
