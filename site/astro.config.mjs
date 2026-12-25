import { defineConfig } from 'astro/config';

const gateway = process.env.GATEWAY ?? 'http://127.0.0.1:3000';

export default defineConfig({
  site: 'https://wigwag.tesarg.com',
  compressHTML: false,
  build: { inlineStylesheets: 'always' },
  // Scripts stay in files, so that the page can forbid all others.
  vite: { build: { assetsInlineLimit: 0 }, server: { proxy: { '/v1': { target: gateway }, '/mcp': { target: gateway }, '/statics': { target: gateway } } } },
  devToolbar: { enabled: false },
});
