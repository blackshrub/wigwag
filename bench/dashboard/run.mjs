// The same inbox in four ways: node run.mjs. Needs Chrome (CHROME=/path/to/chrome). About half a minute.
import { spawn } from 'node:child_process';
import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { brotliCompressSync } from 'node:zlib';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { build } from 'vite';
import solid from 'vite-plugin-solid';

const ROUNDS = Number(process.env.ROUNDS ?? 5);
const CSS = 'body{margin:0;font:14px/1.4 sans-serif}main{display:flex;height:100vh}nav{width:320px;overflow:auto}ol{flex:1;overflow:auto;margin:0;padding:12px;list-style:none}ul{margin:0;padding:0;list-style:none}.row{display:grid;grid-template-columns:1fr auto;padding:8px 12px}.on{background:#eee}ol li{max-width:60%;padding:6px 10px;margin:4px 0;background:#eee}.mine{margin-left:auto!important;background:#fec!important}';
const WAYS = { own: [], preact: [], solid: [solid()], svelte: [svelte({ configFile: false })] };
const JSX = { preact: { jsx: 'automatic', jsxImportSource: 'preact' } };
const out = mkdtempSync(join(tmpdir(), 'dash-'));
const file = { own: 'own.ts', preact: 'preact.tsx', solid: 'solid.tsx', svelte: 'svelte.ts' };
const size = {};
await Promise.all(Object.keys(WAYS).map(async (way) => {
  await build({ root: import.meta.dirname, configFile: false, logLevel: 'error', plugins: WAYS[way], oxc: way === 'preact' ? { jsx: { runtime: 'automatic', importSource: 'preact' } } : undefined,
    build: { outDir: join(out, way), emptyOutDir: true, modulePreload: false, rollupOptions: { input: join(import.meta.dirname, 'src', file[way]), output: { entryFileNames: 'app.js' } } } });
  const js = readFileSync(join(out, way, 'app.js'));
  size[way] = [js.length, brotliCompressSync(js).length];
  writeFileSync(join(out, way, 'index.html'), `<!doctype html><meta charset=utf-8><style>${CSS}</style><div id=app></div><script>onerror=(m)=>{window.wrong=m}</script><script type=module src=app.js></script>`);
}));
const server = createServer((q, a) => { const f = join(out, q.url.endsWith('/') ? `${q.url}index.html` : q.url); try { const b = readFileSync(f); a.setHeader('content-type', f.endsWith('js') ? 'text/javascript' : 'text/html'); a.end(b); } catch { a.statusCode = 404; a.end(); } }).listen(0, '127.0.0.1');
await new Promise((r) => server.once('listening', r));
const home = `http://127.0.0.1:${server.address().port}`;

// Every way has a browser of its own and all run side by side, so that the load of the machine is the same for each.
const LIMIT = 15_000;
const browser = async (way) => {
  const chrome = spawn(process.env.CHROME ?? 'google-chrome', ['--headless=new', '--no-sandbox', '--disable-gpu', '--remote-debugging-port=0', `--user-data-dir=${join(out, `profile-${way}`)}`, 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
  const address = await new Promise((r) => chrome.stderr.on('data', (d) => { const m = String(d).match(/ws:\/\/\S+/); if (m) r(m[0]); }));
  const ws = new WebSocket(address);
  await new Promise((r) => { ws.onopen = r; });
  let n = 0, sessionId; const waiting = new Map();
  ws.onmessage = (e) => { const m = JSON.parse(e.data); waiting.get(m.id)?.(m); waiting.delete(m.id); };
  const send = (method, params = {}) => new Promise((r, no) => { const id = ++n; const late = setTimeout(() => no(new Error(`${way}: ${method} took over ${LIMIT} ms`)), LIMIT); waiting.set(id, (m) => { clearTimeout(late); r(m); }); ws.send(JSON.stringify({ id, method, params, sessionId })); });
  const run = async (expression) => { const { result } = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true }); if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description); return result.result.value; };
  // The tab Chrome starts with does not finish a navigation here, one of our own does.
  const { browserContextId } = (await send('Target.createBrowserContext')).result;
  const { targetId } = (await send('Target.createTarget', { url: 'about:blank', browserContextId })).result;
  sessionId = (await send('Target.attachToTarget', { targetId, flatten: true })).result.sessionId;
  await send('Page.enable'); await send('Emulation.setCPUThrottlingRate', { rate: 4 });
  return { send, run, end: () => { ws.close(); chrome.kill(); } };
};

// Every step ends with the layout it causes, because that is what a person waits for.
const TRY = `(async () => {
  for (let i = 0; !window.ready; i++) { if (window.wrong || i > 600) throw new Error(window.wrong ?? 'never ready'); await new Promise((r) => setTimeout(r, 5)); }
  const tick = () => new Promise((r) => { const c = new MessageChannel(); c.port1.onmessage = r; c.port2.postMessage(0); });
  const time = async (f) => { const a = performance.now(); f(); await tick(); document.querySelector('ol').offsetHeight; return performance.now() - a; };
  const start = performance.getEntriesByName('first-contentful-paint')[0]?.startTime ?? performance.now();
  const open = await time(() => run.open('c5'));
  const S = ['queued', 'sending', 'accepted', 'delivered', 'read'];
  let a = performance.now();
  for (let i = 0; i < 1000; i++) { run.state('c5-' + ((i * 3) % 600), S[i % 5]); if (i % 10 === 9) { await tick(); document.querySelector('ol').offsetHeight; } }
  const states = performance.now() - a;
  a = performance.now();
  for (let i = 0; i < 50; i++) { run.add({ id: 'n' + i, mine: true, text: 'Another one ' + i, at: 1798000000 + i, state: 'queued' }); await tick(); document.querySelector('ol').offsetHeight; }
  const adds = performance.now() - a;
  const find = await time(() => run.type('Person 1')) + await time(() => run.type(''));
  return { start, open, states, adds, find, rows: document.querySelectorAll('nav li').length, bubbles: document.querySelectorAll('ol li').length };
})()`;
const seen = Object.fromEntries(Object.keys(WAYS).map((w) => [w, []]));
const open = [];
try {
  await Promise.all(Object.keys(WAYS).map(async (way) => {
    const page = await browser(way);
    open.push(page);
    for (let round = 0; round < ROUNDS; round++) {
      await page.send('Page.navigate', { url: `${home}/${way}/` });
      await new Promise((r) => setTimeout(r, 400));
      const got = await page.run(TRY);
      if (process.env.LOUD) console.error(way, round, JSON.stringify(got));
      seen[way].push(got);
    }
  }));
} finally {
  for (const page of open) page.end();
  server.close();
}
const middle = (list) => list.sort((a, b) => a - b)[list.length >> 1];
console.log('| Way | Script, packed | Start | Open a chat | 1,000 states | 50 new messages | Search and back |\n| --- | --- | --- | --- | --- | --- | --- |');
for (const [way, all] of Object.entries(seen)) {
  if (all.some((r) => r.rows !== 400 || r.bubbles !== 650)) throw new Error(`${way} shows ${all[0].rows} chats and ${all[0].bubbles} messages`);
  const ms = (k) => `${middle(all.map((r) => r[k])).toFixed(1)} ms`;
  console.log(`| ${way} | ${size[way][0]} B, ${size[way][1]} B | ${['start', 'open', 'states', 'adds', 'find'].map(ms).join(' | ')} |`);
}
