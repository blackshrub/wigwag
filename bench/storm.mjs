#!/usr/bin/env node
// Asks for everything three times at once, lets the receiver of the webhooks fail one call in three, takes it away ten
// times, and kills the gateway in between. Then counts what was lost and what came double.
//
//   node bench/storm.mjs <program> [messages] [kills]
//
// Three requests with one idempotency key have to make one message with one id. The event `message.sent` of each message
// has to reach the receiver, and a repeat has to carry the same request id, so that a receiver can tell.
import http from 'node:http';
import { begin, call, count, end, follow, kill, send, sleep, start } from './practice.mjs';

const [program, messages = 10000, kills = 20] = [process.argv[2], ...process.argv.slice(3).map(Number)];
const seconds = 60, outages = 10, port = 18794;

const taken = new Map(), calls = { all: 0, failed: 0, empty: [] };
let away = false;
const receiver = http.createServer((q, r) => {
  const parts = [];
  q.on('data', (part) => parts.push(part)).on('end', () => {
    const body = Buffer.concat(parts);
    if (!q.headers['x-webhook-request-id']) return r.writeHead(404).end();
    calls.all++;
    if (!body.length) calls.empty.push(JSON.stringify(q.headers));
    // Away means that nobody answers at all. Otherwise the first two tries of an event fail one time in three.
    const fails = away || (Number(q.headers['x-webhook-attempt']) <= 2 && Math.random() < 1 / 3);
    const how = away ? 0 : Math.floor(Math.random() * 3);
    if (fails) calls.failed++;
    if (body.length && (!fails || how === 2)) {
      const { id } = JSON.parse(body).payload;
      taken.set(id, (taken.get(id) ?? new Set()).add(q.headers['x-webhook-request-id']));
    }
    // A failure is a hang-up, an error, or the worst one: the receiver took the event and died before it said so.
    if (!fails) r.end();
    else if (how === 1) r.writeHead(500).end();
    else q.socket.destroy();
  });
}).listen(port, '127.0.0.1');

await begin(program);
await call('POST', '/v1/webhooks', { url: `http://127.0.0.1:${port}/`, events: ['message.sent'] });
const began = Date.now(), promised = new Map(), unlike = [], refused = [];
let next = 0, killed = 0, down = 0;
async function sender() {
  while (next < messages) {
    const n = next++;
    await sleep(began + (n * seconds * 1000) / messages - Date.now());
    const ids = await Promise.all([send(n), send(n), send(n)]).catch((e) => (refused.push(e.message), []));
    if (new Set(ids).size === 1) promised.set(n, ids[0]);
    else unlike.push(n);
  }
}
const over = Promise.all(Array.from({ length: 32 }, sender));
const outage = (async () => {
  while (next < messages) {
    await sleep((seconds * 1000) / outages - 1500);
    if (next >= messages) break;
    down++;
    away = true;
    await sleep(1500);
    away = false;
  }
})();
while (killed < kills && next < messages) {
  await sleep((seconds * 900) / kills - 100);
  await kill();
  killed++;
  await start();
}
await Promise.all([over, outage]);
const went = await follow(promised, 60);
const until = Date.now() + 100_000;
while (taken.size < promised.size && Date.now() < until) await sleep(200);
await end();
receiver.close();
const ids = [...new Set(promised.values())];
const lost = ids.filter((id) => !taken.has(id)).length, double = ids.filter((id) => taken.get(id)?.size > 1).length;
const said = { requests: messages * 3, messages: ids.length, ...went, killed, webhook_calls: calls.all, webhook_calls_that_failed: calls.failed, outages: down, events_lost: lost, events_under_two_ids: double };
console.log(JSON.stringify({ ...said, seconds: Math.round((Date.now() - began) / 1000) }), count(refused), calls.empty.length, calls.empty[0] ?? '');
process.exit(calls.empty.length || lost || double || unlike.length || refused.length || went.accepted !== messages ? 1 : 0);
