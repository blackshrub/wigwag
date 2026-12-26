// Makes src/types.ts from the description a running gateway gives of itself, so that a change of the API that the
// dashboard does not know about stops its build.   node scripts/types.mjs http://127.0.0.1:3000
import { writeFileSync } from 'node:fs';

const doc = await (
  await fetch(`${process.argv[2] ?? 'http://127.0.0.1:3000'}/v1/openapi.json`, { signal: AbortSignal.timeout(10_000) })
).json();
const key = (name) => (/^[a-z_]\w*$/i.test(name) ? name : JSON.stringify(name));
const type = (s) => {
  if (s === true || !s) return 'unknown';
  if (s.$ref) return s.$ref.split('/').pop();
  if (s.const !== undefined) return JSON.stringify(s.const);
  if (s.enum) return s.enum.map((v) => JSON.stringify(v)).join(' | ');
  const many = s.oneOf ?? s.anyOf;
  if (many) {
    const either = [...new Set(many.map(type))].join(' | ');
    return s.properties ? `(${either}) & ${object(s)}` : either;
  }
  if (s.allOf) return s.allOf.map(type).join(' & ');
  const kinds = [s.type].flat().map((t) => {
    if (t === 'integer') return 'number';
    if (t === 'array') return `Array<${type(s.items)}>`;
    if (t === 'object') return object(s);
    return t ?? 'unknown';
  });
  return kinds.join(' | ');
};
const object = (s) => {
  const fields = Object.entries(s.properties ?? {}).map(
    ([name, of]) => `${key(name)}${s.required?.includes(name) ? '' : '?'}: ${type(of)}`,
  );
  if (!fields.length)
    return s.additionalProperties && s.additionalProperties !== true
      ? `Record<string, ${type(s.additionalProperties)}>`
      : 'Record<string, unknown>';
  return `{ ${fields.join('; ')} }`;
};

const lines = ['// Made by `pnpm types` from /v1/openapi.json. Do not change it by hand.', ''];
for (const [name, s] of Object.entries(doc.components.schemas).sort(([a], [b]) => a.localeCompare(b)))
  lines.push(`export type ${name} = ${type(s)};`);
lines.push('', '/** Every operation, by its verb and path below /v1. */', 'export type Operations = {');
for (const [path, verbs] of Object.entries(doc.paths))
  for (const [verb, op] of Object.entries(verbs)) {
    if (!op.operationId) continue;
    const fields = (op.parameters ?? [])
      .filter((p) => p.in === 'path' || p.in === 'query')
      .map((p) => `${key(p.name)}${p.required ? '' : '?'}: ${type(p.schema)}`);
    const body = op.requestBody?.content?.['application/json']?.schema;
    const input = [`{ ${fields.join('; ')} }`, ...(body ? [type(body)] : [])].join(' & ');
    const answer = Object.entries(op.responses).find(([code]) => code.startsWith('2'))?.[1];
    const output = answer?.content?.['application/json'] ? type(answer.content['application/json'].schema) : 'unknown';
    lines.push(`  '${verb.toUpperCase()} ${path.replace(/^\/v1/, '')}': { in: ${input}; out: ${output} };`);
  }
lines.push('};', '');
writeFileSync(new URL('../src/types.ts', import.meta.url), lines.join('\n'));
