#!/usr/bin/env node
// Keeps this project current with WhatsApp. Run it from a timer.
//
//   every run   a real connection with the version WhatsApp Web serves now
//   once a day  WhatsApp Web's own protocol, read from its bundle and compared with the last one we saw
//   once a day  the library's protocol tables, made again from that reading, tested, and merged into the local main branch
//   once a day  a new whatsapp-rust release is built and tested here on a copy, and never merged by itself
//   once a day  routes that GOWA added and docs/parity.md does not list
//   once a day  a new release of another gateway is started without a network, filled with test keys and moved here.
//               Tables newer than the ones we know are merged like the protocol tables
//
// WATCH_STATE   folder for the state, the reports and bin/gateway + bin/whatspec + bin/protoc
// WATCH_SCRATCH folder for builds, may be emptied at any time
// WATCH_NOTIFY  command that gets a level (OK, WARN, CRIT) and a message
// WATCH_PUSH    remote that also gets renewed protocol tables, such as origin. Left out, they stay in the local main branch
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

import * as gowa from './try-move.mjs';

const repo = path.resolve(import.meta.dirname, '..');
const state = path.resolve(process.env.WATCH_STATE ?? path.join(repo, 'data/watch'));
const scratch = path.resolve(process.env.WATCH_SCRATCH ?? path.join(state, 'scratch'));
const bin = (name) => path.join(state, 'bin', name);
const memoryFile = path.join(state, 'state.json');
fs.mkdirSync(path.join(state, 'reports'), { recursive: true });
fs.mkdirSync(scratch, { recursive: true });
const memory = fs.existsSync(memoryFile) ? JSON.parse(fs.readFileSync(memoryFile, 'utf8')) : {};
const TABLES = 'Protocol tables of WhatsApp Web';
const MOVES = 'Tables of';
// The gateways people move from. `versions` are the tables with their version numbers, in the order of TESTED in the reader.
const GATEWAYS = [
  { ...gowa, name: 'GOWA', reader: 'src/moves/gowa.rs', kept: 'tests/moves/gowa/tables', versions: ['whatsmeow_version', 'schema_info'] },
];
const today = new Date().toISOString().slice(0, 10);

const say = (level, text) => {
  console.log(`${level} ${text}`);
  if (process.env.WATCH_NOTIFY) spawnSync(process.env.WATCH_NOTIFY, [level, text], { stdio: 'inherit' });
};
const git = (dir, ...args) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
const run = (cmd, args, options = {}) =>
  spawnSync(cmd, args, { encoding: 'utf8', timeout: 20 * 60_000, maxBuffer: 1 << 28, ...options });
const fetchText = async (url) => {
  const answer = await fetch(url, { headers: { 'user-agent': 'compat-check' }, signal: AbortSignal.timeout(30_000) });
  if (!answer.ok) throw new Error(`${url} answered ${answer.status}`);
  return answer.text();
};

function connect(program) {
  const out = run(program, ['check'], { timeout: 90_000 });
  try {
    return JSON.parse(out.stdout.trim().split('\n').at(-1));
  } catch {
    return { ok: false, problem: (out.error?.message ?? out.stderr ?? '').trim().split('\n').at(-1) || 'no answer' };
  }
}

async function connection() {
  let result = connect(bin('gateway'));
  if (!result.ok) {
    await new Promise((r) => setTimeout(r, Number(process.env.WATCH_RETRY_MS ?? 60_000)));
    result = connect(bin('gateway'));
  }
  const version = result.live_version ?? 'unknown';
  if (!result.ok) say('CRIT', `WhatsApp gateway: cannot connect with WhatsApp Web ${version}. ${result.problem}`);
  else if (memory.connection && !memory.connection.ok) say('OK', `WhatsApp gateway: connects again, WhatsApp Web ${version}`);
  else console.log(`connected with ${version} in ${result.qr_after_ms} ms`);
  memory.connection = { ...result, at: new Date().toISOString() };
}

// A change here can stop messages. Everything else (feature flags, telemetry, new operations) goes in the report only.
const CORE = new Set(['tokens', 'stanza', 'incoming', 'srvreq', 'notif', 'iq']);

function protocol() {
  const [now, last] = [path.join(state, 'protocol-new'), path.join(state, 'protocol')];
  const count = (folder) => {
    const lock = path.join(folder, 'bundles.lock.json');
    return fs.existsSync(lock) ? JSON.parse(fs.readFileSync(lock, 'utf8')).bundleCount : 0;
  };
  // WhatsApp Web often serves a small set of its files (250 of 943 on 2026-12-25). Read as the whole, that looks like
  // hundreds of removed features, so a set that shrank is thrown away and asked for again.
  const enough = count(last) * 0.8;
  for (let attempt = 1; ; attempt++) {
    const cache = path.join(scratch, 'bundles');
    for (const folder of [now, cache]) fs.rmSync(folder, { recursive: true, force: true });
    const read = run(bin('whatspec'), ['update', '--cache', cache, '--out', now], { timeout: 180_000 });
    if (read.status === 0 && count(now) >= enough) break;
    const why = read.status === 0 ? `only ${count(now)} of ${count(last)} files` : (read.stderr ?? '').trim().split('\n').at(-1);
    console.log(`protocol, attempt ${attempt}: ${why}`);
    if (attempt === 6) throw new Error(`could not read the whole protocol: ${why}`);
  }
  const version = JSON.parse(fs.readFileSync(path.join(now, 'manifest.json'), 'utf8')).waVersion;
  if (fs.existsSync(last)) {
    const diff = JSON.parse(run(bin('whatspec'), ['diff', last, now, '--json']).stdout);
    const risky = diff.changes.filter((c) => c.domain === 'tokens' || (CORE.has(c.domain) && ['removed', 'changed'].includes(c.kind)));
    const report = path.join(state, 'reports', `${today}-protocol.txt`);
    const lines = risky.map((c) => `${c.domain} ${c.kind}: ${[c.identity].flat().join(' / ')}\n  before: ${JSON.stringify(c.before)}\n  after:  ${JSON.stringify(c.after)}`);
    fs.writeFileSync(report, `${lines.join('\n')}\n\n${run(bin('whatspec'), ['diff', last, now]).stdout}`);
    const text = `WhatsApp gateway: the protocol changed in ${version}, ${risky.length} change(s) can affect messages. Report: ${report}`;
    if (risky.length) say(risky.some((c) => c.domain === 'tokens') ? 'CRIT' : 'WARN', text);
    else console.log(`protocol ${version}: ${diff.changes.length} changes, none in the parts we depend on`);
  }
  fs.rmSync(last, { recursive: true, force: true });
  fs.renameSync(now, last);
  memory.protocol = { version, on: today };
}

const buildEnv = { ...process.env, PATH: `${path.join(state, 'bin')}:${process.env.PATH}`, WATCH_SCRATCH: scratch, CARGO_BUILD_JOBS: '16' };
const cargo = (tree, ...args) =>
  run('cargo', args, { cwd: tree, env: { ...buildEnv, CARGO_TARGET_DIR: path.join(scratch, 'target') } });

/** Gives the job a copy of main to change. */
async function onMain(job) {
  const tree = path.join(scratch, 'tables');
  git(repo, 'worktree', 'prune');
  if (fs.existsSync(tree)) git(repo, 'worktree', 'remove', '--force', tree);
  git(repo, 'worktree', 'add', '-q', '--detach', tree, 'main');
  try {
    return await job(tree);
  } finally {
    git(repo, 'worktree', 'remove', '--force', tree);
  }
}

/** Puts what is staged in this copy into main, when every test passes and it connects. */
function merge(tree, message, log) {
  const test = cargo(tree, 'test');
  fs.appendFileSync(log, `${test.stdout}\n${test.stderr}\n`);
  const answer = test.status === 0 ? connect(path.join(scratch, 'target/debug/wigwag')) : { ok: false, problem: 'the tests fail' };
  if (!answer.ok) throw new Error(`"${message}" does not work: ${answer.problem}. Log: ${log}`);
  git(tree, 'commit', '-q', '-m', message);
  git(repo, 'merge', '-q', '--ff-only', git(tree, 'rev-parse', 'HEAD'));
  fs.copyFileSync(path.join(scratch, 'target/debug/wigwag'), `${bin('gateway')}.new`);
  fs.renameSync(`${bin('gateway')}.new`, bin('gateway'));
}

// Our copy of the library follows WhatsApp Web, not the pace of upstream. Nothing is merged unless the tests pass and it connects.
async function tables() {
  const live = path.join(state, 'protocol');
  const checkout = path.join(scratch, 'library');
  const reviewed = path.join(scratch, 'reviewed');
  const log = path.join(state, 'reports', `${today}-tables.txt`);
  const fetchAt = (dir, url, rev) => {
    if (!fs.existsSync(path.join(dir, '.git'))) execFileSync('git', ['init', '-q', dir]);
    git(dir, 'fetch', '-q', '--depth', '1', url, rev);
    git(dir, 'checkout', '-q', '-f', 'FETCH_HEAD');
  };
  const commit = fs.readFileSync(path.join(repo, 'vendor/README.md'), 'utf8').match(/commit `(\w+)`/)[1];
  fetchAt(checkout, 'https://github.com/oxidezap/whatsapp-rust', commit);
  const lock = JSON.parse(fs.readFileSync(path.join(checkout, 'tools/whatspec-codegen/whatspec.lock.json'), 'utf8'));
  fetchAt(reviewed, lock.repo, lock.rev);
  await onMain((tree) => {
    const script = path.join(tree, 'scripts/protocol-tables.mjs');
    const made = run('node', [script, checkout, live, path.join(reviewed, 'generated'), path.join(tree, 'vendor')], { env: buildEnv });
    fs.writeFileSync(log, `${made.stdout}\n${made.stderr}\n`);
    if (made.status !== 0) throw new Error(`the tables could not be made. Log: ${log}`);
    const { version } = JSON.parse(made.stdout);
    // The version stamp alone changes several times a day and is no reason for a commit.
    git(tree, 'add', '-A', 'vendor');
    const changed = git(tree, 'diff', '--cached', '-U0', '--', 'vendor')
      .split('\n')
      .some((line) => /^[-+](?![-+])/.test(line) && !/\d\.\d+\.\d{6,}|\d{10}|^[-+](proto|desc) [0-9a-f]{64}$/.test(line));
    if (!changed) console.log(`tables: nothing but the version changed in ${version}`);
    else {
      merge(tree, `${TABLES} ${version}`, log);
      console.log(`tables: ${version} tested, connected and merged`);
    }
    memory.tables = { version, on: today };
  });
}

// Only protocol tables go out by themselves. Anything else that waits in main is for a person to push.
function publish() {
  const remote = process.env.WATCH_PUSH;
  if (!remote) return;
  git(repo, 'fetch', '-q', remote, 'main');
  const waiting = git(repo, 'log', '--format=%s', 'FETCH_HEAD..main').split('\n').filter(Boolean);
  const other = waiting.find((subject) => !subject.startsWith(TABLES));
  if (other) {
    // Work in progress needs no message, but nobody knows about a merge that this script made.
    if (other.startsWith(MOVES) && memory.waits !== other) say('WARN', `WhatsApp gateway: "${other}" is in main and waits for a push by hand`);
    memory.waits = other;
    return console.log(`push: not done, "${other}" waits in main as well`);
  }
  if (!waiting.length) return;
  git(repo, 'push', '-q', remote, 'main:main');
  console.log(`push: ${waiting[0]} is on ${remote}`);
}

async function library() {
  const newest = JSON.parse(await fetchText('https://crates.io/api/v1/crates/whatsapp-rust')).crate.max_stable_version;
  const ours = fs.readFileSync(path.join(repo, 'Cargo.lock'), 'utf8').match(/name = "whatsapp-rust"\nversion = "([^"]+)"/)[1];
  if (newest === ours || memory.library?.tested === newest) {
    memory.library = { ...memory.library, on: today };
    return console.log(`whatsapp-rust ${ours}, newest ${newest}`);
  }
  const copy = path.join(scratch, 'candidate');
  fs.rmSync(copy, { recursive: true, force: true });
  execFileSync('git', ['clone', '-q', '--local', '--no-hardlinks', repo, copy]);
  const manifest = path.join(copy, 'Cargo.toml');
  fs.writeFileSync(manifest, fs.readFileSync(manifest, 'utf8').replace(/^(whatsapp-rust = )"[^"]+"/m, `$1"${newest}"`));
  const log = path.join(state, 'reports', `${today}-whatsapp-rust-${newest}.txt`);
  const test = run('cargo', ['test', '-j', '16'], { cwd: copy, env: { ...process.env, CARGO_TARGET_DIR: path.join(scratch, 'target') } });
  fs.writeFileSync(log, `${test.stdout}\n${test.stderr}`);
  const live = test.status === 0 ? connect(path.join(scratch, 'target/debug/wigwag')) : { ok: false, problem: 'the tests fail' };
  fs.appendFileSync(log, `\n${JSON.stringify(live)}\n`);
  if (live.ok) say('OK', `WhatsApp gateway: whatsapp-rust ${newest} passes every test and connects. We use ${ours}, ready to merge.`);
  else say('WARN', `WhatsApp gateway: whatsapp-rust ${newest} is out but does not work here yet: ${live.problem}. Log: ${log}`);
  fs.rmSync(copy, { recursive: true, force: true });
  memory.library = { tested: newest, ok: live.ok, on: today };
}

async function parity() {
  const spec = await fetchText('https://raw.githubusercontent.com/aldinokemal/go-whatsapp-web-multidevice/main/docs/openapi.yaml');
  const listed = fs.readFileSync(path.join(repo, 'docs/parity.md'), 'utf8');
  const missing = [];
  let route;
  for (const line of spec.split('\n')) {
    route = line.match(/^ {2}(\/[^:]*):\s*$/)?.[1] ?? (/^\S/.test(line) ? undefined : route);
    const method = line.match(/^ {4}(get|post|put|patch|delete):/)?.[1].toUpperCase();
    if (route && method && !listed.includes(`\`${method} ${route}\``)) missing.push(`${method} ${route}`);
  }
  const fresh = missing.filter((m) => !memory.parity?.missing.includes(m));
  if (fresh.length) say('WARN', `WhatsApp gateway: GOWA has ${fresh.length} route(s) we do not list: ${fresh.slice(0, 5).join(', ')}`);
  else console.log(`GOWA: ${missing.length} unlisted routes, none new`);
  memory.parity = { missing, on: today };
}

/** Fills the folder this release made with test keys and moves it. Returns what is wrong, or nothing. */
async function tryMove(gateway, version, program, folder) {
  const { name, reader, kept, versions } = gateway;
  const log = path.join(state, 'reports', `${today}-${name}-${version}.txt`);
  await gateway.start(version, program, folder);
  const text = gateway.tables(folder);
  fs.copyFileSync(path.join(folder, 'output.txt'), log);
  const found = gateway.newest(text);
  const without = versions.find((table) => !found[table]);
  if (without) return `it starts without the table ${without}: ${fs.readFileSync(log, 'utf8').trim().split('\n').at(-1)}`;
  return onMain((tree) => {
    const home = path.join(tree, kept);
    const known = fs.readdirSync(home).some((f) => fs.readFileSync(path.join(home, f), 'utf8') === text);
    fs.writeFileSync(path.join(home, `${version}.sql`), text);
    const source = fs.readFileSync(path.join(tree, reader), 'utf8');
    const raised = source.replace(/(const TESTED: .* = \[)(.*)\]/, (_, start, tested) => {
      const higher = tested.split(', ').map((n, i) => Math.max(n, found[versions[i]]));
      return `${start}${higher.join(', ')}]`;
    });
    fs.writeFileSync(path.join(tree, reader), raised);
    const test = cargo(tree, 'test', '-p', 'wigwag', '--lib', '--test', 'it', 'move');
    const said = `${test.stdout}\n${test.stderr}`;
    fs.appendFileSync(log, said);
    if (test.status !== 0) {
      const lines = [new RegExp(`(?<=^${version}: ).*(\\n +.*)*`, 'm'), /(?<=panicked at .*\n).*(\n +.*)*/, /^error.*(\n +.*)*/m];
      return `${lines.map((line) => said.match(line)?.[0]).find(Boolean) ?? test.error?.message}. Log: ${log}`;
    }
    if (known && raised === source) return console.log(`${name} ${version}: moves, its tables are known`);
    git(tree, 'add', kept, reader);
    merge(tree, `${MOVES} ${name} ${version}`, log);
    console.log(`${name} ${version}: moves, its tables are merged`);
  });
}

async function moves() {
  for (const gateway of GATEWAYS) {
    const { name } = gateway;
    const all = await gateway.releases();
    const last = all.findIndex((r) => r.version === memory.moves?.[name]?.tried);
    const fresh = last < 0 ? all.slice(-1) : all.slice(last + 1);
    if (!fresh.length) console.log(`${name}: ${all.at(-1).version} was tried, nothing is newer`);
    for (const release of fresh) {
      const { version } = release;
      const place = path.join(scratch, 'moves', name, version);
      fs.rmSync(place, { recursive: true, force: true });
      const program = gateway.download(release, path.join(place, 'program'));
      const problem = await tryMove(gateway, version, program, path.join(place, 'folder'));
      fs.rmSync(place, { recursive: true, force: true });
      const before = memory.moves?.[name];
      // One that failed is tried again every day, because the repair is a change on our side.
      if (problem && before?.failed?.[version]) console.log(`${name} ${version}: still does not move: ${problem}`);
      else if (problem) say('WARN', `WhatsApp gateway: ${name} ${version} is out and does not move here yet: ${problem}`);
      const now = problem ? { ...before, failed: { ...before?.failed, [version]: problem } } : { tried: version };
      memory.moves = { ...memory.moves, [name]: now };
    }
  }
  memory.moves = { ...memory.moves, on: today };
}

let failed = false;
const step = async (name, job) => {
  try {
    await job();
  } catch (e) {
    failed = true;
    memory.errors = { ...memory.errors, [name]: (memory.errors?.[name] ?? 0) + 1 };
    // One bad night at a site we read is not worth a message. Three in a row is.
    if (memory.errors[name] === 3) say('WARN', `WhatsApp gateway: the ${name} check failed three times. ${e.message}`);
    else console.error(`${name}: ${e.message}`);
    return;
  }
  if (memory.errors) delete memory.errors[name];
};
await step('connection', connection);
for (const [name, job] of Object.entries({ protocol, tables, library, parity, moves }))
  if (memory[name]?.on !== today || process.argv.includes('--all')) await step(name, job);
await step('push', publish);
fs.writeFileSync(memoryFile, `${JSON.stringify(memory, null, 2)}\n`);
process.exitCode = failed ? 1 : 0;
