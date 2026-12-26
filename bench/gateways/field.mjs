#!/usr/bin/env node
// Starts every self-hosted gateway on an empty folder, one at a time, and measures what needs no linked number.
//
//   node bench/gateways/field.mjs <compose file> [rounds] [result file] [only,these,names]
//
// Each gateway runs from its own image with the settings of its quick start, and with the database and Redis that quick
// start asks for. The network has no way out, so nothing reaches WhatsApp. Needs Linux, Docker and root, for /proc.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const [compose, rounds = '5', output, only] = process.argv.slice(2);
const secret = 'bench-password';
const basic = { authorization: `Basic ${Buffer.from(`bench:${secret}`).toString('base64')}` };
const json = { 'content-type': 'application/json' };
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const median = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];
const docker = (...args) => execFileSync('docker', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 1 << 28 }).trim();
const up = (...services) => docker('compose', '-f', compose, 'up', '-d', '--no-deps', '--pull', 'never', ...services);
const post = (url, headers, body = {}) =>
  fetch(url, { method: 'POST', headers: { ...json, ...headers }, body: JSON.stringify(body), signal: AbortSignal.timeout(30000) });

// `route` is the list of devices, asked with a login. `answer` is the status that counts as the first answer: the two
// Evolution gateways refuse every route with 503 until they are registered online, and that refusal is their answer.
// `browser` adds one device and asks for its QR code, which is when a gateway with a browser starts it.
const wahaKey = { 'x-api-key': secret };
const openwaKey = { 'x-api-key': `${secret}-${secret}-${secret}` };
const gateways = {
  wigwag: { url: 'http://10.213.77.10:3000', route: '/v1/devices', headers: basic },
  gowa: { url: 'http://10.213.77.11:3000', route: '/devices', headers: basic },
  waha: {
    url: 'http://10.213.77.12:3000', route: '/api/sessions?all=true', headers: wahaKey,
    browser: (url) => post(`${url}/api/sessions`, wahaKey, { name: 'default', start: true }),
  },
  'waha-gows': { url: 'http://10.213.77.13:3000', route: '/api/sessions?all=true', headers: wahaKey },
  evolution: {
    url: 'http://10.213.77.16:8080', route: '/instance/fetchInstances', headers: { apikey: secret }, answer: 503,
    first: { 'evolution-postgres': ['pg_isready', '-h', '127.0.0.1', '-U', 'evolution'], 'evolution-redis': ['redis-cli', 'ping'] },
  },
  'evolution-go': {
    url: 'http://10.213.77.18:4000', route: '/instance/all', headers: { apikey: secret }, answer: 503,
    first: { 'evolution-go-postgres': ['pg_isready', '-h', '127.0.0.1', '-U', 'postgres'] },
  },
  openwa: {
    url: 'http://10.213.77.19:2785', route: '/api/sessions', headers: openwaKey,
    browser: async (url) => {
      const made = await (await post(`${url}/api/sessions`, openwaKey, { name: 'bench' })).json();
      return post(`${url}/api/sessions/${made.id ?? made.data?.id}/start`, openwaKey);
    },
  },
  waxum: { url: 'http://10.213.77.22:3451', route: '/api/v1/sessions', headers: { authorization: `Bearer ${secret}` } },
  wuzapi: { url: 'http://10.213.77.20:8080', route: '/admin/users', headers: { authorization: secret } },
  wppconnect: {
    url: 'http://10.213.77.21:21465', route: '/api/show-all-sessions', method: 'POST', headers: { 'x-secret-key': secret },
    browser: async (url) => {
      const { token } = await (await post(`${url}/api/bench/${secret}/generate-token`, {})).json();
      return post(`${url}/api/bench/start-session`, { authorization: `Bearer ${token}` }, { waitQrCode: false });
    },
  },
};

const idOf = (service) => docker('compose', '-f', compose, 'ps', '-aq', service);
const startedAt = (service) => Date.parse(docker('inspect', '-f', '{{.State.StartedAt}}', idOf(service)));

// Every process of the containers with its share of the memory, so that a page used by two processes counts once.
// Docker may keep the processes in a group below the one of the container, so all groups below it are read.
function memory(ids) {
  const processes = [];
  for (const [service, id] of ids) {
    const group = `/sys/fs/cgroup/system.slice/docker-${id}.scope`;
    const lists = fs.readdirSync(group, { recursive: true }).filter((file) => path.basename(file) === 'cgroup.procs');
    const before = processes.length;
    for (const pid of lists.flatMap((file) => fs.readFileSync(path.join(group, file), 'utf8').split('\n').filter(Boolean)))
      try {
        const kB = Number(fs.readFileSync(`/proc/${pid}/smaps_rollup`, 'utf8').match(/^Pss:\s+(\d+)/m)[1]);
        processes.push({ service, name: fs.readFileSync(`/proc/${pid}/comm`, 'utf8').trim(), MB: kB / 1024 });
      } catch {} // It ended between the list and the reading.
    if (processes.length === before) throw new Error(`${service} has no process`);
  }
  return { MB: processes.reduce((sum, p) => sum + p.MB, 0), processes };
}
// Three "postgres" of 5 MB become "evolution-postgres: postgres x3 15.0".
function summary(processes) {
  const groups = {};
  for (const p of processes) {
    const group = (groups[`${p.service}: ${p.name}`] ??= { count: 0, MB: 0 });
    group.count++;
    group.MB += p.MB;
  }
  return Object.entries(groups).map(([name, g]) => `${name} x${g.count} ${g.MB.toFixed(1)}`);
}

async function firstAnswer(g, deadline) {
  let last = 'no answer';
  while (Date.now() < deadline) {
    try {
      const answer = await fetch(g.url + g.route, { method: g.method ?? 'GET', headers: g.headers, signal: AbortSignal.timeout(2000) });
      await answer.arrayBuffer();
      if (answer.status === (g.answer ?? 200)) return Date.now();
      last = `status ${answer.status}`;
    } catch (error) {
      last = error.cause?.code ?? error.name;
    }
    await sleep(5);
  }
  throw new Error(`no ${g.answer ?? 200} from ${g.route}: ${last}`);
}

async function measure(name) {
  const g = gateways[name];
  const helpers = Object.keys(g.first ?? {});
  docker('compose', '-f', compose, 'down', '-v', '--remove-orphans');
  if (helpers.length) up(...helpers);
  for (const [service, command] of Object.entries(g.first ?? {}))
    for (let ready = false, tries = 0; !ready; tries++)
      try {
        docker('compose', '-f', compose, 'exec', '-T', service, ...command);
        ready = true;
      } catch (error) {
        if (tries > 300) throw error;
        await sleep(50);
      }
  up(name);
  const answered = await firstAnswer(g, Date.now() + 180000);
  const own = startedAt(name);
  const all = Math.min(own, ...helpers.map(startedAt));
  await sleep(20000);
  const ids = [...helpers, name].map((service) => [service, idOf(service)]);
  const rest = memory(ids);
  const result = { readyMs: answered - own, withHelpersMs: answered - all, restMB: rest.MB, processes: summary(rest.processes) };
  if (g.browser) {
    const asked = await g.browser(g.url).then((r) => r.status, (error) => error.name);
    let most = { MB: 0, processes: [] };
    for (let i = 0; i < 20; i++) {
      await sleep(1000);
      const now = memory(ids);
      if (now.MB > most.MB) most = now;
    }
    Object.assign(result, { asked, browserMB: most.MB, browserProcesses: summary(most.processes) });
  }
  return result;
}

const names = only ? only.split(',') : Object.keys(gateways);
const runs = Object.fromEntries(names.map((name) => [name, []]));
for (let round = 0; round < Number(rounds); round++)
  for (const name of names.map((_, i) => names[(i + round) % names.length])) {
    const run = await measure(name).catch((error) => ({ error: String(error.stderr || error.message).trim().slice(-400) }));
    if (run.error) fs.writeFileSync(`${compose}.${name}.log`, docker('compose', '-f', compose, 'logs', '--no-color', '--tail', '60'));
    runs[name].push(run);
    console.log(round + 1, name, JSON.stringify(run));
  }
docker('compose', '-f', compose, 'down', '-v', '--remove-orphans');

const result = { measured: new Date().toISOString().slice(0, 10), rounds: Number(rounds), gateways: {} };
for (const [name, list] of Object.entries(runs)) {
  const good = list.filter((r) => !r.error);
  const middle = (key) => (good[0]?.[key] === undefined ? undefined : +median(good.map((r) => r[key])).toFixed(1));
  result.gateways[name] = {
    starts: good.length, readyMs: middle('readyMs'), withHelpersMs: middle('withHelpersMs'), restMB: middle('restMB'),
    processes: good[0]?.processes, browserMB: middle('browserMB'), browserProcesses: good[0]?.browserProcesses,
    everyRestMB: good.map((r) => +r.restMB.toFixed(1)), everyReadyMs: good.map((r) => r.readyMs),
    errors: list.filter((r) => r.error).map((r) => r.error),
  };
}
if (output) fs.writeFileSync(output, `${JSON.stringify(result, null, 2)}\n`);
else console.log(JSON.stringify(result, null, 2));
