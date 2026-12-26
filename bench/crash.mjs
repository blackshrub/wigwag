#!/usr/bin/env node
// Kills the gateway again and again while messages go out, then counts what was lost.
//
//   node bench/crash.mjs <program> [messages] [kills] [folder]
//
// The program runs with --demo, so the messages go to its practice phones and nothing reaches WhatsApp. A message counts
// when the API has answered with its id. In the end each of those has to be accepted, under that id. SIGKILL gives the
// program no chance to finish anything. The kills are spread over the whole time that messages come in. What the kernel
// holds in memory survives SIGKILL, so this measures a crash and not a power cut.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const [program, messages = '10000', kills = '100', folder = fs.mkdtempSync(path.join(os.tmpdir(), 'crash-'))] = process.argv.slice(2);
const port = 18795, base = `http://127.0.0.1:${port}`, devices = 40, people = 25, pause = 800;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const child = { now: undefined };
let key;

async function start() {
  const env = { ...process.env, WIGWAG_LISTEN: `127.0.0.1:${port}`, WIGWAG_DATA: folder, WIGWAG_LOG: 'error' };
  child.now = spawn(program, ['--demo'], { env, stdio: 'ignore' });
  for (;;) {
    try {
      key ??= fs.readFileSync(path.join(folder, 'api-key'), 'utf8').trim();
      await call('GET', '/v1/devices');
      return;
    } catch {}
    await sleep(5);
  }
}
const kill = () => new Promise((resolve) => { child.now.once('exit', resolve); child.now.kill('SIGKILL'); });
async function call(method, route, body, extra) {
  const headers = { authorization: `Bearer ${key}`, 'content-type': 'application/json', ...extra };
  const answer = await fetch(base + route, { method, headers, body: body && JSON.stringify(body), signal: AbortSignal.timeout(5000) });
  const said = await answer.json();
  if (!answer.ok) throw Object.assign(new Error(JSON.stringify(said)), { status: answer.status });
  return said;
}
const count = (list) => list.reduce((all, one) => ({ ...all, [one]: (all[one] ?? 0) + 1 }), {});

await start();
for (let d = 0; d < devices; d++) {
  await call('POST', '/v1/devices', { id: `d${d}` });
  await call('PATCH', `/v1/devices/d${d}/settings`, { new_chats_per_minute: 0, new_chats_per_day: 0 });
  await call('GET', `/v1/devices/d${d}/qr`);
}
while ((await call('GET', '/v1/devices')).some((d) => d.state !== 'logged_in')) await sleep(100);

const began = Date.now(), promised = new Map(), refused = [];
// A little longer than the kills take, so that the last one also falls into the middle.
const every = (+kills * pause * 1.12) / +messages;
let next = 0, killed = 0, halfway = 0;
async function sender() {
  while (next < +messages) {
    const n = next++, device = `d${n % devices}`;
    await sleep(began + n * every - Date.now());
    for (;;) {
      try {
        // The key makes a request that got no answer safe to send again.
        const body = { to: `62812000005${String(Math.floor(n / devices) % people).padStart(2, '0')}`, text: `Message ${n}` };
        const made = await call('POST', `/v1/devices/${device}/messages/text`, body, { 'idempotency-key': `n${n}` });
        promised.set(n, [device, made.id]);
        break;
      } catch (e) {
        if (e.status && e.status < 500) { refused.push(e.message); break; }
        await sleep(20);
      }
    }
  }
}
const senders = Promise.all(Array.from({ length: 32 }, sender));
while (killed < +kills && next < +messages) {
  await sleep(pause * (0.4 + Math.random()) - 100);
  const waiting = (await call('GET', '/v1/devices')).reduce((sum, d) => sum + d.waiting, 0);
  await kill();
  killed++;
  halfway += waiting;
  await start();
}
await senders;

const states = [], open = new Map(promised), until = Date.now() + 60_000;
while (open.size && Date.now() < until) {
  const left = [...open];
  for (let i = 0; i < left.length; i += 64)
    await Promise.all(left.slice(i, i + 64).map(async ([n, [device, id]]) => {
      const now = await call('GET', `/v1/devices/${device}/messages/${id}`);
      if (['queued', 'sending'].includes(now.state)) return;
      open.delete(n);
      states.push(now.state === 'failed' ? `failed ${now.error_code}` : 'accepted');
    }));
  if (open.size) await sleep(200);
}
await kill();
fs.rmSync(folder, { recursive: true, force: true });
const ids = new Set([...promised.values()].map(([, id]) => id)).size, went = count(states);
const said = { messages: +messages, promised: promised.size, ids, killed, unfinished_at_a_kill: Math.round(halfway / killed), refused: refused.length, ...went, lost: ids - (went.accepted ?? 0) };
console.log(JSON.stringify({ ...said, seconds: Math.round((Date.now() - began) / 1000) }), refused[0] ?? '');
process.exit(said.lost || refused.length || ids !== +messages ? 1 : 0);
