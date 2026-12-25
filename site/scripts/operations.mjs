// Makes public/operations.json, what the API page shows, from the description a running gateway gives of itself.
//   node scripts/operations.mjs http://127.0.0.1:3000
import { writeFileSync } from 'node:fs';

const doc = await (await fetch(`${process.argv[2] ?? 'http://127.0.0.1:3000'}/v1/openapi.json`)).json();
const see = (x) => {
  const about = x?.description;
  while (x?.$ref) x = x.$ref.split('/').slice(1).reduce((at, part) => at[part], doc);
  return about && x ? { ...x, description: about } : (x ?? {});
};
const real = (schema) => {
  const s = see(schema);
  const one = (s.anyOf ?? s.oneOf)?.filter((x) => x.type !== 'null');
  return one?.length === 1 ? { ...see(one[0]), description: s.description ?? see(one[0]).description } : s;
};

const type = (schema) => {
  const s = real(schema);
  const many = s.enum ?? s.oneOf?.map((x) => x.const).filter(Boolean);
  if (many?.length) return many.filter((x) => x !== null).join(' | ');
  const own = [s.type].flat().filter((t) => t && t !== 'null').join(' or ');
  return own === 'array' ? `list of ${type(s.items ?? {}).split(' | ').length > 1 ? 'words' : type(s.items ?? {})}` : own || 'object';
};

// A small picture, because the sandbox has no way out to fetch one.
const FLAG = {
  base64: 'iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAXElEQVR42u3YQQkAIBBFwY1jCfvHEMzg3S0hyIeBV2Cur+5Z0RUAAAAAAAAAAAAAAAAAAwAfAnuNJAAAAAAAAAAAAAAAAAAAAAAABZAGcOAAAAAAAAAAAAAAAAILgGV6+pqKpUg8gAAAAASUVORK5CYII=',
};
const SAMPLES = {
  to: '6281200000001', phone: '6281200000001', chat: '6281200000001', contact: '6281200000001', participants: ['6281200000001', '6281200000002'], phones: ['6281200000001', '6281200000404'],
  text: 'Hello from the API page.', url: 'https://wigwag.tesarg.com/og.png', link: 'https://wigwag.tesarg.com', name: 'Try-out', question: 'Which day suits you?', options: ['Friday', 'Saturday'], answer: 'Friday',
  latitude: -7.2575, longitude: 112.7521, emoji: '👍', title: 'Opening hours', about: 'Open from nine to five', starts_at: Math.floor(Date.now() / 1000) + 864000, send_at: Math.floor(Date.now() / 1000) + 864000,
  file: FLAG, picture: FLAG, note: 'Prefers mornings', groups: ['120363025246125486@g.us'], group: '120363025246125486@g.us', user: '6281200000002',
  message_ids: ['3EB0C767D26A1B3F5C'], invite: 'https://chat.whatsapp.com/AbCdEfGhIjKlMnOpQrStUv', code: 'AbCdEfGhIjKlMnOpQrStUv', shortcut: 'hours', button: 'Choose', correct: 'Friday',
  owner: '6281200000001', product_id: '4711', first_at: Math.floor(Date.now() / 1000) + 864000, contacts: [{ name: 'Ana', phone: '6281200000001' }], content: { type: 'text', text: 'Hi {{name}}' }, recipients: [{ to: '6281200000002', variables: { name: 'Ben' } }],
  color: 1, description: 'Made on the API page', keyword: 'price', message: 'Hello',
};
const sample = (name, schema, depth = 0) => {
  if (name in SAMPLES) return SAMPLES[name];
  const s = real(schema);
  if (s.default !== undefined && s.default !== null) return s.default;
  const word = s.enum?.[0] ?? s.const ?? s.oneOf?.[0]?.const;
  if (word !== undefined) return word;
  const kind = [s.type].flat().find((t) => t !== 'null');
  if (kind === 'array') return depth > 3 ? [] : [sample('', s.items ?? {}, depth + 1)];
  if (kind === 'boolean') return true;
  if (kind === 'integer' || kind === 'number') return s.minimum || 1;
  if (kind === 'object' || s.oneOf || s.anyOf) return depth > 3 ? {} : body(s.oneOf?.[0] ?? s.anyOf?.[0] ?? s, depth + 1);
  return 'text';
};
const body = (schema, depth = 0) => {
  const s = real(schema);
  return Object.fromEntries((s.required ?? []).map((name) => [name, sample(name, s.properties[name], depth)]));
};
const field = (name, schema, required) => ({ name, type: type(schema), about: see(schema).description ?? real(schema).description ?? '', ...(required && { required: true }) });

const areas = {};
for (const [path, verbs] of Object.entries(doc.paths))
  for (const [verb, op] of Object.entries(verbs)) {
    if (!op.operationId) continue;
    const params = (op.parameters ?? []).map(see);
    const content = op.requestBody?.content ?? {};
    const json = content['application/json']?.schema;
    const s = json && real(json);
    const fields = s?.properties ? Object.entries(s.properties).map(([n, p]) => field(n, p, s.required?.includes(n))) : [];
    (areas[op.tags[0]] ??= []).push({
      id: op.operationId, verb: verb.toUpperCase(), path, about: op.summary, scope: op['x-permission'],
      in: params.filter((p) => p.in === 'path' && p.name !== 'device').map((p) => ({ ...field(p.name, p.schema, true), sample: SAMPLES[p.name] ?? '' })),
      query: params.filter((p) => p.in === 'query').map((p) => ({ ...field(p.name, p.schema, p.required), ...(p.description && { about: p.description }) })),
      fields: fields.sort((a, b) => !!b.required - !!a.required),
      ...(s && { body: s.oneOf ? { type: 'text', to: SAMPLES.to, text: SAMPLES.text } : body(json) }),
    });
  }
writeFileSync(new URL('../public/operations.json', import.meta.url), JSON.stringify({ version: doc.info.version, areas }));
console.log(Object.values(areas).flat().length, 'operations');
