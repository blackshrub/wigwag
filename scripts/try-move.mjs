#!/usr/bin/env node
// Keeps the empty tables of old GOWA releases, so tests/it/moves.rs can move the folder of each of them.
//
//   node scripts/try-move.mjs <version...>   for example 7.11.0 8.3.0, or `all`
//
// Each release is downloaded, started for a few seconds on an empty folder without any network, and deleted. When it
// stores things in a way no earlier release did, its tables go to tests/moves/gowa/tables/<version>.sql.
//
// MOVE_SCRATCH    folder for the programs and what they write. Left out, a folder that is removed afterwards.
// MOVE_LIBRARIES  folder with a libvips.so.42 for the old releases that ask for it. One without any code is enough.
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as wait } from 'node:timers/promises';
import { DatabaseSync } from 'node:sqlite';

const PROJECT = 'aldinokemal/go-whatsapp-web-multidevice';
const DATABASES = ['whatsapp.db', 'chatstorage.db'];
const kept = path.resolve(import.meta.dirname, '../tests/moves/gowa/tables');

/** Every release that has a program for Linux on amd64, oldest first. */
export async function releases() {
  const all = [];
  for (let page = 1; ; page++) {
    const url = `https://api.github.com/repos/${PROJECT}/releases?per_page=100&page=${page}`;
    const answer = await fetch(url, { headers: { 'user-agent': 'try-move' }, signal: AbortSignal.timeout(30_000) });
    if (!answer.ok) throw new Error(`${url} answered ${answer.status}`);
    const some = await answer.json();
    if (!some.length) break;
    all.push(...some);
  }
  const found = all.map(({ tag_name, published_at, assets }) => {
    const version = tag_name.replace(/^v/, '');
    const fits = assets.filter((a) => /linux.amd64/i.test(a.name));
    // One release also carries the files of the one before it.
    const file = fits.find((a) => a.name.includes(version)) ?? fits[0];
    return { version, at: published_at, url: file?.browser_download_url };
  });
  return found.filter((r) => r.url).sort((a, b) => a.at.localeCompare(b.at));
}

/** Downloads the program of a release into this folder and returns its path. */
export function download({ url }, folder) {
  fs.mkdirSync(folder, { recursive: true });
  const file = path.join(folder, path.basename(url));
  const patience = ['--retry', '5', '--retry-all-errors', '--speed-limit', '100000', '--speed-time', '10'];
  execFileSync('curl', ['-sSfL', ...patience, '-o', file, url], { stdio: ['ignore', 'ignore', 'pipe'] });
  if (file.endsWith('.zip')) {
    execFileSync('unzip', ['-qo', file, '-d', folder]);
    fs.rmSync(file);
  }
  const program = fs.readdirSync(folder).map((f) => path.join(folder, f)).find((f) => !/\.(md|txt)$/i.test(f));
  fs.chmodSync(program, 0o755);
  return program;
}

/** Runs the program on this folder, where it can reach nobody, until its databases stop changing. */
export async function start(version, program, folder, seconds = 30) {
  const storages = path.join(folder, 'storages');
  // Some releases do not make it themselves.
  fs.mkdirSync(storages, { recursive: true });
  const log = fs.openSync(path.join(folder, 'output.txt'), 'w');
  const args = Number.parseInt(version, 10) < 5 ? [] : ['rest'];
  // The newest releases refuse to start without a password.
  const env = { PATH: process.env.PATH, HOME: folder, APP_BASIC_AUTH: 'made:up' };
  if (process.env.MOVE_LIBRARIES) env.LD_LIBRARY_PATH = process.env.MOVE_LIBRARIES;
  const child = spawn('timeout', ['-k', '2', String(seconds), 'unshare', '-rn', program, ...args], {
    cwd: folder,
    env,
    stdio: ['ignore', log, log],
  });
  const ended = once(child, 'exit');
  const look = () => fs.readdirSync(storages).map((f) => `${f} ${fs.statSync(path.join(storages, f)).mtimeMs}`).join();
  let [before, since] = ['', Date.now()];
  while (child.exitCode === null && !(before.includes('whatsapp.db') && Date.now() - since > 2000)) {
    await wait(200);
    const now = look();
    if (now !== before) [before, since] = [now, Date.now()];
  }
  child.kill();
  await ended;
  fs.closeSync(log);
}

/** Both databases as text: their tables and the numbers of their versions, and nothing else. */
export function tables(folder) {
  return DATABASES.map((name) => path.join(folder, 'storages', name))
    .filter((file) => fs.existsSync(file))
    .map((file) => {
      const db = new DatabaseSync(file);
      const made = db.prepare(`SELECT name, sql FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'`).all();
      const lines = made.map((t) => `${t.sql};`);
      for (const { name } of made.filter((t) => ['whatsmeow_version', 'schema_info'].includes(t.name))) {
        const rows = db.prepare(`SELECT * FROM ${name} ORDER BY version`).all();
        const columns = Object.keys(rows[0] ?? {}).filter((c) => c !== 'updated_at');
        const values = rows.map((r) => `(${columns.map((c) => r[c]).join(', ')})`);
        if (rows.length) lines.push(`INSERT INTO ${name} (${columns.join(', ')}) VALUES ${values.join(', ')};`);
      }
      db.close();
      return [`-- ${path.basename(file)}`, ...lines, ''].join('\n');
    })
    .join('');
}

/** The highest version of each table that keeps one. */
export function newest(text) {
  const rows = text.matchAll(/^INSERT INTO (\w+) .*\((\d+)[^(]*\);$/gm);
  return Object.fromEntries([...rows].map(([, table, version]) => [table, Number(version)]));
}

async function main(wanted) {
  if (!wanted.length) {
    console.error('usage: try-move.mjs <version...> | all');
    process.exit(2);
  }
  const versions = wanted.map((v) => v.replace(/^v/, ''));
  const list = (await releases()).filter((r) => wanted.includes('all') || versions.includes(r.version));
  const missing = versions.filter((v) => v !== 'all' && !list.some((r) => r.version === v));
  if (missing.length) console.log(`no program for Linux: ${missing.join(', ')}`);
  const scratch = process.env.MOVE_SCRATCH ?? fs.mkdtempSync(path.join(os.tmpdir(), 'try-move-'));
  fs.mkdirSync(kept, { recursive: true });
  const known = new Map(fs.readdirSync(kept).map((f) => [fs.readFileSync(path.join(kept, f), 'utf8'), path.basename(f, '.sql')]));
  let failed = missing.length;
  for (const release of list) {
    const { version } = release;
    const [programs, folder] = ['program', 'folder'].map((part) => path.join(scratch, version, part));
    fs.rmSync(path.join(scratch, version), { recursive: true, force: true });
    try {
      await start(version, download(release, programs), folder);
      const text = tables(folder);
      if (!text) throw new Error(fs.readFileSync(path.join(folder, 'output.txt'), 'utf8').trim().slice(0, 300));
      const same = known.get(text);
      if (!same) {
        fs.writeFileSync(path.join(kept, `${version}.sql`), text);
        known.set(text, version);
      }
      const numbers = Object.entries(newest(text)).map((pair) => pair.join(' '));
      console.log(`${version}: ${numbers.join(', ')}, ${same ? `the same as ${same}` : 'new'}`);
    } catch (e) {
      failed += 1;
      console.log(`${version}: FAILED ${String(e.stderr ?? e.message).trim()}`);
    }
    fs.rmSync(programs, { recursive: true, force: true });
  }
  if (!process.env.MOVE_SCRATCH) fs.rmSync(scratch, { recursive: true, force: true });
  process.exitCode = failed ? 1 : 0;
}

if (import.meta.main) await main(process.argv.slice(2));
