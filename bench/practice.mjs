// A gateway with 40 practice numbers that can be killed at any moment. Used by crash.mjs and storm.mjs.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export const devices = 40, people = 25;
const port = 18795, base = `http://127.0.0.1:${port}`;
const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'wigwag-bench-'));
let child, key, program;

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, Math.max(ms, 1)));
/** How often each value is in a list. */
export const count = (list) => list.reduce((all, one) => ({ ...all, [one]: (all[one] ?? 0) + 1 }), {});

export async function call(method, route, body, extra) {
  const headers = { authorization: `Bearer ${key}`, 'content-type': 'application/json', ...extra };
  const answer = await fetch(base + route, { method, headers, body: body && JSON.stringify(body), signal: AbortSignal.timeout(5000) });
  const said = await answer.json();
  if (!answer.ok) throw Object.assign(new Error(JSON.stringify(said)), { status: answer.status });
  return said;
}

/** SIGKILL gives the program no chance to finish anything. */
export const kill = () => new Promise((resolve) => { child.once('exit', resolve); child.kill('SIGKILL'); });

/** Starts the program and waits until it answers. */
export async function start() {
  const env = { ...process.env, WIGWAG_LISTEN: `127.0.0.1:${port}`, WIGWAG_DATA: folder, WIGWAG_LOG: 'error' };
  child = spawn(program, ['--demo'], { env, stdio: 'ignore' });
  for (;;) {
    try {
      key ??= fs.readFileSync(path.join(folder, 'api-key'), 'utf8').trim();
      return await call('GET', '/v1/devices');
    } catch {}
    await sleep(5);
  }
}

/** Starts the program for the first time and links the numbers. New chats are not paced, that is another promise. */
export async function begin(file) {
  program = file;
  await start();
  for (let d = 0; d < devices; d++) {
    await call('POST', '/v1/devices', { id: `d${d}` });
    await call('PATCH', `/v1/devices/d${d}/settings`, { new_chats_per_minute: 0, new_chats_per_day: 0 });
    await call('GET', `/v1/devices/d${d}/qr`);
  }
  while ((await call('GET', '/v1/devices')).some((d) => d.state !== 'logged_in')) await sleep(100);
}

export async function end() {
  await kill();
  fs.rmSync(folder, { recursive: true, force: true });
}

/** Asks for message `n` until there is an answer. The key makes that safe. Gives the id. */
export async function send(n) {
  const body = { to: `62812000005${String(Math.floor(n / devices) % people).padStart(2, '0')}`, text: `Message ${n}` };
  for (;;) {
    try {
      return (await call('POST', `/v1/devices/d${n % devices}/messages/text`, body, { 'idempotency-key': `n${n}` })).id;
    } catch (e) {
      if (e.status && e.status < 500) throw e;
      await sleep(20);
    }
  }
}

/** Asks for each message until it is done or the time is over. `ids` maps the number of a message to its id. */
export async function follow(ids, seconds) {
  const states = [], open = new Map(ids), until = Date.now() + seconds * 1000;
  while (open.size && Date.now() < until) {
    const left = [...open];
    for (let i = 0; i < left.length; i += 64)
      await Promise.all(left.slice(i, i + 64).map(async ([n, id]) => {
        const { state, error_code } = await call('GET', `/v1/devices/d${n % devices}/messages/${id}`);
        if (state === 'queued' || state === 'sending') return;
        open.delete(n);
        states.push(state === 'failed' ? `failed ${error_code}` : 'accepted');
      }));
    if (open.size) await sleep(200);
  }
  return count(states);
}
