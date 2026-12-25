#!/usr/bin/env node
// Runs other gateways next to ours on this machine and measures what needs no linked number.
//
//   node bench/gateways/run.mjs <wigwag binary> <gowa binary> [rounds]
//
// Same login, same loopback, same load, one at a time, order swapped every round. Needs `wrk`.
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const [wigwag, gowa, rounds = '5'] = process.argv.slice(2);
const login = 'bench:bench-password';
const auth = `Basic ${Buffer.from(login).toString('base64')}`;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const median = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];

const gateways = {
  wigwag: { port: 3951, args: [], env: { WIGWAG_LISTEN: '127.0.0.1:3951', WIGWAG_BASIC_AUTH: login }, bin: wigwag },
  gowa: {
    port: 3952,
    bin: gowa,
    env: {},
    // Its dashboard download is off, so the start does not depend on GitHub.
    args: ['rest', '--host=127.0.0.1', '--port=3952', `--basic-auth=${login}`, '--ui-enabled=false'],
  },
};

function memory(pid) {
  const text = fs.readFileSync(`/proc/${pid}/smaps_rollup`, 'utf8');
  return Number(text.match(/^Pss:\s+(\d+)/m)[1]) / 1024;
}
function load(port, route) {
  const url = `http://127.0.0.1:${port}${route}`;
  const out = spawnSync('wrk', ['-t4', '-c64', '-d3s', '--latency', '-H', `Authorization: ${auth}`, url], { encoding: 'utf8' }).stdout;
  const unit = { us: 0.001, ms: 1, s: 1000 };
  const p99 = out.match(/99%\s+([\d.]+)(us|ms|s)/);
  return {
    perSecond: Math.round(Number(out.match(/Requests\/sec:\s+([\d.]+)/)[1])),
    p99: Number((Number(p99[1]) * unit[p99[2]]).toFixed(2)),
    failed: Number(out.match(/Non-2xx or 3xx responses: (\d+)/)?.[1] ?? 0),
  };
}

const results = Object.fromEntries(Object.keys(gateways).map((name) => [name, []]));
for (let round = 0; round < Number(rounds); round++) {
  const order = Object.keys(gateways);
  if (round % 2) order.reverse();
  for (const name of order) {
    const g = gateways[name];
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), `versus-${name}-`));
    const started = process.hrtime.bigint();
    const child = spawn(path.resolve(g.bin), g.args, { cwd: folder, stdio: 'ignore', env: { PATH: process.env.PATH, HOME: folder, WIGWAG_DATA: folder, ...g.env } });
    let ready = 0;
    for (let i = 0; i < 5000 && !ready; i++) {
      const ok = await fetch(`http://127.0.0.1:${g.port}/devices`, { headers: { authorization: auth } }).then((r) => r.ok, () => false);
      if (ok) ready = Number(process.hrtime.bigint() - started) / 1e6;
      else await sleep(2);
    }
    if (!ready) throw new Error(`${name} did not start`);
    await sleep(1000);
    const idle = memory(child.pid);
    const devices = load(g.port, '/devices');
    const after = memory(child.pid);
    results[name].push({ ready, idle, devices, after });
    child.kill('SIGTERM');
    await new Promise((resolve) => child.once('exit', resolve));
    fs.rmSync(folder, { recursive: true, force: true });
  }
}
for (const [name, list] of Object.entries(results))
  console.log(
    JSON.stringify({
      name,
      binaryMB: +(fs.statSync(gateways[name].bin).size / 1e6).toFixed(1),
      readyMs: Math.round(median(list.map((r) => r.ready))),
      idleMB: +median(list.map((r) => r.idle)).toFixed(1),
      afterLoadMB: +median(list.map((r) => r.after)).toFixed(1),
      devicesPerSecond: median(list.map((r) => r.devices.perSecond)),
      devicesP99ms: median(list.map((r) => r.devices.p99)),
      everyP99ms: list.map((r) => r.devices.p99),
      failed: list.reduce((sum, r) => sum + r.devices.failed, 0),
    }),
  );
