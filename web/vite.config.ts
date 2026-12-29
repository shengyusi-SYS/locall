import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

const apiUrl = process.env.LOCALL_API_URL ?? 'http://127.0.0.1:13131';
const tokenFile = process.env.LOCALL_LOCAL_TOKEN_FILE;

export default defineConfig({
  plugins: [react(), {
    name: 'locall-local-session',
    apply: 'serve',
    configureServer(server) {
      const dir = process.env.LOCALL_DEV_WEB_DIR;
      if (!dir && !tokenFile) return;
      const target = new URL(apiUrl);
      if (server.config.server.host !== '127.0.0.1' || server.config.server.cors
        || !['127.0.0.1', '[::1]'].includes(target.hostname)
        || !['http:', 'https:'].includes(target.protocol) || target.username || target.password) {
        throw new Error('Local sign-in requires a loopback API and --host 127.0.0.1 without CORS');
      }
      if (!dir) return;
      server.httpServer?.once('listening', () => {
        const address = server.httpServer?.address();
        if (!address || typeof address === 'string') return;
        // Preserve the launch ticket and invitation across the development redirect.
        writeFileSync(resolve(dir, 'index.html'), `<!doctype html><title>Locall</title><script>
          const target = new URL('http://127.0.0.1:${address.port}');
          target.pathname = location.pathname;
          target.search = location.search;
          const fragment = new URLSearchParams(location.hash.slice(1));
          fragment.delete('local-token');
          target.hash = fragment.toString();
          location.replace(target);
        </script>`);
      });
    },
    async transformIndexHtml() {
      if (!tokenFile) return [];
      const token = readFileSync(tokenFile, 'utf8').trim();
      const response = await fetch(new URL('/api/v1/session/launch', apiUrl), {
        method: 'POST', redirect: 'error',
        headers: { 'Content-Type': 'application/json', 'X-Locall-Request': '1' },
        body: JSON.stringify({ token }),
      });
      if (!response.ok) throw new Error('Could not issue a local launch ticket');
      const { ticket } = await response.json() as { ticket: string };
      return [{ tag: 'meta', attrs: { name: 'locall-launch', content: ticket }, injectTo: 'head-prepend' }];
    },
  }],
  build: {
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            // Keep route-only dependencies such as charts out of the startup bundles.
            { name: 'react', test: /node_modules[\\/]react-dom[\\/]/ },
            { name: 'vendor', test: /node_modules[\\/]/, tags: ['$initial'] },
            { name: 'app', tags: ['$initial'] },
            { name: 'shared', minShareCount: 2, entriesAware: true, entriesAwareMergeThreshold: 8 * 1024 },
          ],
        },
      },
    },
  },
  server: {
    cors: tokenFile || process.env.LOCALL_DEV_WEB_DIR ? false : undefined,
    proxy: {
      '/api': {
        target: apiUrl,
        changeOrigin: true,
        configure: (proxy) => {
          proxy.on('proxyReq', (request) => {
            if (request.getHeader('origin')) request.setHeader('origin', apiUrl);
          });
        },
      },
    },
  },
});
