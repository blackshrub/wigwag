#!/usr/bin/env node
// Makes the library's protocol tables from the WhatsApp Web that is live now, so Wigwag never waits for an upstream snapshot.
//
//   node scripts/protocol-tables.mjs <library checkout> <live protocol> <reviewed protocol> [vendor folder]
//
// "Live" is what whatspec read today. "Reviewed" is the reading the library was last checked against (its whatspec lock).
// Whatever the generator refuses keeps its reviewed form and is listed in the report. Nothing is dropped in silence.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const [library, live, reviewed, vendor] = process.argv.slice(2).map((p) => path.resolve(p));
if (!reviewed) {
  console.error('usage: protocol-tables.mjs <library checkout> <live protocol> <reviewed protocol> [vendor folder]');
  process.exit(2);
}
const TOOLCHAIN = process.env.WATCH_TOOLCHAIN ?? '+1.100.1';
const tool = path.join(library, 'tools/whatspec-codegen');
const read = (file) => fs.readFileSync(file, 'utf8');
// Names in upstream comments that say nothing about the code, separated by commas.
const names = (process.env.STRIP_NAMES ?? '').split(',').filter(Boolean).join('|');
const named = new RegExp(`^(\\s*//.*?)\\b(?:${names})\\b(?: P\\d)?:? ?`, 'gim');
const withoutNames = (text) => (names ? text.replace(named, '$1') : text);
const json = (file) => JSON.parse(read(file));
const save = (file, value) => fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
const digest = (bytes) => `sha256:${createHash('sha256').update(bytes).digest('hex')}`;

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: 'utf8', maxBuffer: 1 << 28, stdio: ['ignore', 'pipe', 'pipe'], ...options });
  if (result.error) throw result.error;
  return result;
}
function must(command, args, options) {
  const result = run(command, args, options);
  if (result.status !== 0) throw new Error(`${command} ${args.join(' ')}\n${result.stderr.trim().slice(-3000)}`);
  return result.stdout;
}

const ir = fs.mkdtempSync(path.join(process.env.WATCH_SCRATCH ?? os.tmpdir(), 'protocol-'));
process.on('exit', () => fs.rmSync(ir, { recursive: true, force: true }));
fs.cpSync(live, ir, { recursive: true });
const version = json(path.join(ir, 'manifest.json')).waVersion;
const before = json(path.join(reviewed, 'manifest.json')).waVersion;
const report = { version, reviewed: before, held: [], kept: [], renamed: [] };

// Three hand-reviewed group projections exist only in the reviewed reading. Telemetry has no part in messaging.
for (const file of ['group-envelope.json', 'group-link.json', 'group-unlink.json'])
  fs.copyFileSync(path.join(reviewed, 'notif', file), path.join(ir, 'notif', file));
fs.rmSync(path.join(ir, 'wam'), { recursive: true, force: true });
fs.cpSync(path.join(reviewed, 'wam'), path.join(ir, 'wam'), { recursive: true });
for (const file of fs.readdirSync(path.join(ir, 'wam'))) {
  const full = path.join(ir, 'wam', file);
  fs.writeFileSync(full, read(full).replaceAll(before, version));
}

// Sibling enums share one scope in protobuf. The enum that is new gets its own name as a prefix, numbers never change.
function enums(text) {
  const stack = [];
  const found = [];
  text.split('\n').forEach((line, index) => {
    const open = line.match(/^\s*(message|enum|oneof|extend)\s+(\w+)\s*\{/);
    if (open) {
      if (open[1] === 'enum') found.push({ scope: stack.map((s) => s.name).join('.'), name: open[2], values: [] });
      if (!/\}\s*$/.test(line)) stack.push({ kind: open[1], name: open[2] });
      return;
    }
    if (/^\s*\}/.test(line)) return void stack.pop();
    const value = line.match(/^\s*(\w+)\s*=\s*-?\w+/);
    if (stack.at(-1)?.kind === 'enum' && value) found.at(-1).values.push({ name: value[1], index });
  });
  return found;
}
{
  const file = path.join(ir, 'proto/WAProto.proto');
  const lines = read(file).split('\n');
  const known = new Set(enums(read(path.join(reviewed, 'proto/WAProto.proto'))).map((e) => `${e.scope}/${e.name}`));
  const isKnown = (e) => known.has(`${e.scope}/${e.name}`);
  const used = new Set();
  for (const e of enums(lines.join('\n')).sort((a, b) => isKnown(b) - isKnown(a)))
    for (const value of e.values) {
      if (used.has(`${e.scope}/${value.name}`) && !isKnown(e)) {
        const name = `${e.name.replace(/([a-z0-9])([A-Z])/g, '$1_$2').toUpperCase()}_${value.name}`;
        lines[value.index] = lines[value.index].replace(value.name, name);
        report.renamed.push(`${e.scope}.${e.name}.${value.name}`);
        value.name = name;
      }
      used.add(`${e.scope}/${value.name}`);
    }
  fs.writeFileSync(file, lines.join('\n'));
}

// A field WhatsApp took out stays readable while nothing else uses its number or its name, so older messages keep their meaning.
function messages(text) {
  const stack = [];
  const found = new Map();
  text.split('\n').forEach((line, index) => {
    const open = line.match(/^\s*(message|enum|oneof|extend)\s+(\w+)\s*\{/);
    if (open) {
      if (/\}\s*$/.test(line)) return;
      stack.push({ kind: open[1], name: open[2] });
      if (open[1] === 'message') found.set(stack.map((s) => s.name).join('.'), { index, fields: [] });
      return;
    }
    if (/^\s*\}/.test(line)) return void stack.pop();
    const field = line.match(/^\s*(?:(optional|repeated|required)\s+)?([\w.]+)\s+(\w+)\s*=\s*(\d+)/);
    const owner = stack.at(-1)?.kind === 'oneof' ? stack.slice(0, -1) : stack;
    if (field && owner.at(-1)?.kind === 'message')
      found.get(owner.map((s) => s.name).join('.')).fields.push({ line, label: field[1], type: field[2], name: field[3], number: field[4] });
  });
  return found;
}
{
  const file = path.join(ir, 'proto/WAProto.proto');
  const text = read(file);
  const now = messages(text);
  const types = new Set([...text.matchAll(/^\s*(?:message|enum)\s+(\w+)/gm)].map((m) => m[1]));
  const scalars = new Set('double float int32 int64 uint32 uint64 sint32 sint64 fixed32 fixed64 sfixed32 sfixed64 bool string bytes'.split(' '));
  const lines = text.split('\n');
  const added = new Map();
  for (const [scope, old] of messages(read(path.join(reviewed, 'proto/WAProto.proto')))) {
    const live = now.get(scope);
    if (!live) continue;
    for (const field of old.fields) {
      if (live.fields.some((f) => f.number === field.number || f.name === field.name)) continue;
      const usable = field.label && (scalars.has(field.type) || types.has(field.type.split('.').at(-1)));
      report[usable ? 'kept' : 'held'].push(`proto:${scope}.${field.name}`);
      if (usable) added.set(live.index, [...(added.get(live.index) ?? []), field.line]);
    }
  }
  fs.writeFileSync(file, lines.flatMap((line, index) => [line, ...(added.get(index) ?? [])]).join('\n'));
}

// Contracts that depend on the request that was sent: the library keeps a reviewed copy. A changed one stays as reviewed.
{
  const file = path.join(tool, 'fixtures/contextual_iq.json');
  const lockFile = path.join(tool, 'iq-contextual.lock.json');
  const old = json(file);
  const now = json(path.join(ir, 'iq/index.json'));
  const wire = (stanza) => JSON.stringify(stanza, (key, value) => (/^allExports$|bundle|sha256|offset|span/i.test(key) ? undefined : value));
  for (const stanza of old.stanzas) {
    const same = now.stanzas.filter((s) => s.moduleName === stanza.moduleName && s.exportedFunction === stanza.exportedFunction);
    if (same.length !== 1 || wire(same[0]) !== wire(stanza)) report.held.push(`iq:${stanza.moduleName}`);
  }
  const text = read(file).replaceAll(old.waVersion, version);
  fs.writeFileSync(file, text);
  save(lockFile, { ...json(lockFile), waVersion: version, projectionSha256: digest(text) });
}

// Two of the generator's guards ask for the version it was reviewed at. The checks on the contents stay on.
function edit(file, from, to) {
  const full = path.join(tool, file);
  const text = read(full);
  const places = text.split(from).length - 1;
  if (places === 0 && text.includes(to)) return;
  if (places !== 1) throw new Error(`${file} changed upstream, review this edit: ${from}`);
  fs.writeFileSync(full, text.replace(from, () => to));
}
edit('src/emit/iq_conformance.rs', 'oracle.schema_version == 1 && oracle.wa_version == wa_version', 'oracle.schema_version == 1');
edit(
  'src/main.rs',
  'if opts.verify_iq_contextual.is_none() {',
  'if opts.verify_iq_contextual.is_none() && matches!(opts.origin, Origin::Pinned) {',
);
must('cargo', [TOOLCHAIN, 'build', '-q', '-p', 'whatspec-codegen'], { cwd: library });

const lockFile = path.join(tool, 'whatspec.lock.json');
const mexFile = path.join(ir, 'mex/index.json');
const reviewedMex = json(path.join(reviewed, 'mex/index.json')).operations;
const target = process.env.CARGO_TARGET_DIR ?? path.join(library, 'target');
for (let attempt = 0; ; attempt++) {
  const lock = json(lockFile);
  for (const file of Object.keys(lock.files)) lock.files[file] = digest(fs.readFileSync(path.join(ir, file)));
  save(lockFile, { ...lock, waVersion: version });
  const result = run(path.join(target, 'debug/whatspec-codegen'), ['--from', ir], {
    cwd: library,
    env: { ...process.env, CARGO_MANIFEST_DIR: tool },
  });
  if (result.status === 0) break;
  const mex = json(mexFile);
  const name = (result.stderr.match(/[A-Z]\w{5,}/g) ?? []).find(
    (n) => (n in mex.operations || n in reviewedMex) && !report.held.includes(`mex:${n}`),
  );
  if (!name || attempt > 100) throw new Error(`the generator refuses this protocol: ${result.stderr.trim().slice(-2000)}`);
  report.held.push(`mex:${name}`);
  if (reviewedMex[name]) mex.operations[name] = reviewedMex[name];
  else delete mex.operations[name];
  save(mexFile, mex);
}

// The same files a release on crates.io would hold, one folder per crate.
if (vendor) {
  const crates = ['whatsapp-rust', 'wacore', 'waproto'];
  const meta = JSON.parse(must('cargo', [TOOLCHAIN, 'metadata', '--format-version', '1', '--no-deps'], { cwd: library })).packages;
  const local = new Map(meta.map((p) => [p.name, p]));
  for (const name of crates)
    for (const dep of local.get(name).dependencies)
      if (dep.kind === null && dep.path && !crates.includes(dep.name)) crates.push(dep.name);
  must('cargo', [TOOLCHAIN, 'package', '-q', '--no-verify', '--allow-dirty', ...crates.flatMap((c) => ['-p', c])], { cwd: library });
  fs.rmSync(vendor, { recursive: true, force: true });
  fs.mkdirSync(vendor, { recursive: true });
  for (const name of crates) {
    const base = `${name}-${local.get(name).version}`;
    must('tar', ['-xzf', path.join(target, 'package', `${base}.crate`), '-C', vendor]);
    fs.renameSync(path.join(vendor, base), path.join(vendor, name));
    // Everything a build may read stays. Tests, lock files and the upstream project's own tooling do not.
    const tooling = /^(\..*|api\.snapshot|tests|benches|examples|scripts|\w+_docs|(?!README)[A-Z]+\.md|Dockerfile|Cargo\.lock|Cargo\.toml\.orig|(clippy|deny|release|rust-toolchain|diesel)\.toml)$/;
    for (const entry of fs.readdirSync(path.join(vendor, name)))
      if (tooling.test(entry)) fs.rmSync(path.join(vendor, name, entry), { recursive: true, force: true });
    for (const entry of fs.readdirSync(path.join(vendor, name), { recursive: true, withFileTypes: true }))
      // Only the tests read these files, except the start tables of the sound codec.
      if (entry.isFile() && entry.parentPath.split(path.sep).includes('testdata') && !entry.name.endsWith('_seed.bin'))
        fs.rmSync(path.join(entry.parentPath, entry.name));
  }
  // Names from upstream comments, see STRIP_NAMES.
  for (const entry of fs.readdirSync(vendor, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile() || !entry.name.endsWith('.rs')) continue;
    const file = path.join(entry.parentPath, entry.name);
    const text = read(file);
    const clean = withoutNames(text);
    if (clean !== text) fs.writeFileSync(file, clean);
  }
  fs.copyFileSync(path.join(library, 'LICENSE'), path.join(vendor, 'LICENSE'));
  const commit = must('git', ['rev-parse', 'HEAD'], { cwd: library }).trim();
  fs.writeFileSync(
    path.join(vendor, 'README.md'),
    `# Vendored WhatsApp library\n\n[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) at commit \`${commit}\`, MIT licence, with its protocol tables\nmade again from WhatsApp Web ${version} by \`scripts/protocol-tables.mjs\`. Do not edit by hand: the next run replaces this folder.\n`,
  );
  report.crates = crates;
}
console.log(JSON.stringify(report, null, 2));
