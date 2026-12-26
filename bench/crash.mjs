#!/usr/bin/env node
// Kills the gateway again and again while messages go out, then counts what was lost.
//
//   node bench/crash.mjs <program> [messages] [kills]
//
// A message counts when the API has answered with its id. In the end each of those has to be accepted, under that id. The
// kills are spread over the whole time that messages come in. The program runs with --demo, so you need no number. What
// the kernel holds in memory survives SIGKILL, so this measures a crash and not a power cut.
import { begin, call, end, follow, kill, send, sleep, start } from './practice.mjs';

const [program, messages = 10000, kills = 100] = [process.argv[2], ...process.argv.slice(3).map(Number)];
const pause = 800;
// A little longer than the kills take, so that the last one also falls into the middle.
const every = (kills * pause * 1.12) / messages;

await begin(program);
const began = Date.now(), promised = new Map(), refused = [];
let next = 0, killed = 0, halfway = 0;
async function sender() {
  while (next < messages) {
    const n = next++;
    await sleep(began + n * every - Date.now());
    await send(n).then((id) => promised.set(n, id), (e) => refused.push(e.message));
  }
}
const senders = Promise.all(Array.from({ length: 32 }, sender));
while (killed < kills && next < messages) {
  await sleep(pause * (0.4 + Math.random()) - 100);
  halfway += (await call('GET', '/v1/devices')).reduce((sum, d) => sum + d.waiting, 0);
  await kill();
  killed++;
  await start();
}
await senders;
const went = await follow(promised, 60);
await end();
const ids = new Set(promised.values()).size;
const said = { messages, promised: ids, killed, unfinished_at_a_kill: Math.round(halfway / killed), refused: refused.length, ...went, lost: ids - (went.accepted ?? 0) };
console.log(JSON.stringify({ ...said, seconds: Math.round((Date.now() - began) / 1000) }), refused[0] ?? '');
process.exit(said.lost || ids !== messages ? 1 : 0);
