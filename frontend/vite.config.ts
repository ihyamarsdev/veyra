import tailwind from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [react(), tailwind()],
  // The content security policy refuses inlined (data:) fonts. This is an internal tool, one chunk is fine.
  build: { assetsInlineLimit: 0, chunkSizeWarningLimit: 800 },
  // The API accepts changes only from PUBLIC_URL, so set that to http://localhost:5173 when using this.
  server: { proxy: Object.fromEntries(['/api', '/mcp', '/skills', '/.well-known', '/oauth/token', '/oauth/register'].map((p) => [p, 'http://localhost:8090'])) },
})
