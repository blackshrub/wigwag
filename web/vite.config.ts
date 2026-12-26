import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { brotliCompressSync, constants, gzipSync } from 'node:zlib';
import { defineConfig, type Plugin } from 'vite';
import solid from 'vite-plugin-solid';

/** The gateway sends these as they are, so it never packs anything itself. Browsers take br only over HTTPS. */
const packed: Plugin = {
  name: 'packed',
  closeBundle() {
    const all = readdirSync('dist', { recursive: true, withFileTypes: true }).filter((f) => f.isFile() && /\.(js|css|svg|webmanifest)$/.test(f.name));
    for (const f of all) {
      const at = join(f.parentPath, f.name);
      const plain = readFileSync(at);
      writeFileSync(`${at}.br`, brotliCompressSync(plain, { params: { [constants.BROTLI_PARAM_QUALITY]: 11 } }));
      writeFileSync(`${at}.gz`, gzipSync(plain, { level: 9 }));
    }
  },
};

const to = process.env.GATEWAY ?? 'http://127.0.0.1:3000';
export default defineConfig(({ command }) => ({
  base: command === 'serve' ? '/dashboard/' : './',
  plugins: [solid(), packed],
  build: { target: 'es2023', modulePreload: { polyfill: false }, assetsInlineLimit: 0, rolldownOptions: { input: ['index.html', 'link.html'] } },
  server: {
    proxy: {
      '/v1': { target: to, ws: true },
      '/statics': to,
      '/link': { target: to, bypass: (asked) => (asked.method === 'GET' ? '/dashboard/link.html' : undefined) },
    },
  },
}));
