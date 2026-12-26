import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

const apiUrl = process.env.LOCALL_API_URL ?? 'http://127.0.0.1:13131';

export default defineConfig({
  plugins: [react(), {
    name: 'locall-local-session',
    apply: 'serve',
    configureServer(server) {
      const dir = process.env.LOCALL_DEV_WEB_DIR;
      if (!dir) return;
      if (server.config.server.host !== '127.0.0.1') throw new Error('The local management session requires --host 127.0.0.1');
      server.httpServer?.once('listening', () => {
        const address = server.httpServer?.address();
        if (!address || typeof address === 'string') return;
        // Vite injects the local session itself. Preserve deep links, never forward the token.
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
    transformIndexHtml() {
      const path = process.env.LOCALL_LOCAL_TOKEN_FILE;
      if (!path) return [];
      try {
        const token = readFileSync(path, 'utf8').trim();
        return [{ tag: 'script', children: `sessionStorage.setItem('locall.local-token',${JSON.stringify(token)})`, injectTo: 'head-prepend' }];
      } catch { return []; }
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
