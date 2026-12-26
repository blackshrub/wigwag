// Turns the operations of the gateway into the fields a person sees in n8n.
import type { INodeProperties, INodePropertyOptions } from 'n8n-workflow';
import areas from './operations.json';

export type Field = { name: string; type: string; about: string; required?: boolean };
export type Operation = {
  id: string;
  verb: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
  path: string;
  about: string;
  scope: string;
  in: Field[];
  query: Field[];
  fields: Field[];
};

const AREAS = areas as unknown as Record<string, Operation[]>;
export const OPERATIONS = new Map(Object.values(AREAS).flatMap((all) => all.map((o) => [o.id, o] as const)));

const WORDS: Record<string, string> = {
  id: 'ID', ids: 'IDs', url: 'URL', qr: 'QR', lid: 'LID', a: 'a', an: 'an', and: 'and', at: 'at', for: 'for', from: 'From', in: 'in', of: 'of', on: 'on', or: 'or', the: 'the', to: 'To',
};
const title = (name: string) =>
  name
    .split('_')
    .map((word, n) => (n && WORDS[word]) || (WORDS[word] ?? word).replace(/^./, (c) => c.toUpperCase()))
    .join(' ');
const plain = (about: string) => about.replaceAll('`', '').replace(/\s+/g, ' ').trim();
const first = (about: string) => plain(about).split(/(?<=[\w)])[.:] /)[0].replace(/\.$/, '');

export const isTime = (f: Field) => f.type === 'integer' && (/unix/i.test(f.about) || f.name.endsWith('_at'));
export const isFile = (f: Field) => f.type === 'object' && ['file', 'picture', 'play'].includes(f.name);
export const isJson = (f: Field) => ['object', 'list of object', 'list of integer', 'list of words'].includes(f.type);

/** One field of a request as n8n shows it. */
const property = (f: Field): INodeProperties => {
  const base = { displayName: title(f.name), name: f.name, description: plain(f.about), ...(f.required && { required: true }) };
  if (f.type.includes(' | ')) {
    const options = f.type.split(' | ').map((value) => ({ name: title(value), value }));
    return { ...base, type: 'options', options, default: options[0].value };
  }
  if (isFile(f)) {
    const description = `The binary field that holds the file, such as data. Or an address that starts with http, or the ID of a file Wigwag has. ${f.name === 'file' ? '' : base.description}`;
    return { ...base, type: 'string', default: f.required ? 'data' : '', description: description.trim() };
  }
  if (isTime(f)) return { ...base, type: 'dateTime', default: '', description: base.description.replace(/unix (time in )?seconds( to)?/i, 'The time to').replace(/^The time to\.?$/, '') };
  if (isJson(f)) return { ...base, type: 'json', default: f.type === 'object' ? '{}' : '[]' };
  if (f.type === 'list of string') return { ...base, type: 'string', typeOptions: { multipleValues: true }, default: [] };
  if (f.type === 'boolean') return { ...base, type: 'boolean', default: true };
  if (f.type === 'integer' || f.type === 'number') return { ...base, type: 'number', default: 0 };
  const rows = ['text', 'caption', 'message', 'note', 'about'].includes(f.name) ? { typeOptions: { rows: 4 } } : {};
  return { ...base, type: 'string', default: '', ...rows };
};

export const MORE = 'more';
export const EXTRA = 'extra_json';

const properties = (): INodeProperties[] => {
  const resources = Object.keys(AREAS).map((area) => ({ name: title(area).replace(/ies$/, 'y').replace(/([^su])s$/, '$1'), value: area }));
  const all: INodeProperties[] = [
    { displayName: 'Resource', name: 'resource', type: 'options', noDataExpression: true, options: resources, default: 'messages' },
  ];
  // The same field of several operations is one field, so the description stays small.
  const shared = new Map<string, INodeProperties>();
  const add = (area: string, operation: string, what: INodeProperties) => {
    const key = `${area} ${JSON.stringify(what)}`;
    const there = shared.get(key);
    if (there) return void (there.displayOptions!.show!.operation as string[]).push(operation);
    shared.set(key, { ...what, displayOptions: { show: { resource: [area], operation: [operation] } } });
  };
  for (const [area, operations] of Object.entries(AREAS)) {
    const options: INodePropertyOptions[] = operations.map((o) => {
      const name = title(o.id.slice(area.length + 1));
      return { name: name === 'List' ? 'Get Many' : name, value: o.id, description: plain(o.about), action: first(o.about) };
    });
    const usual = area === 'messages' ? 'messages_send_text' : operations[0].id;
    const show = { show: { resource: [area] } };
    all.push({ displayName: 'Operation', name: 'operation', type: 'options', noDataExpression: true, displayOptions: show, options, default: usual });
    for (const o of operations) {
      if (o.path.includes('{device}')) {
        add(area, o.id, {
          displayName: 'Device',
          name: 'device',
          type: 'resourceLocator',
          default: { mode: 'list', value: '' },
          required: true,
          description: 'The WhatsApp number to use',
          modes: [
            { displayName: 'From List', name: 'list', type: 'list', typeOptions: { searchListMethod: 'devices' } },
            { displayName: 'By ID', name: 'id', type: 'string', placeholder: 'shop' },
          ],
        });
      }
      for (const f of o.in) add(area, o.id, { ...property({ ...f, required: true }), name: `in_${f.name}` });
      const fields = [...o.query, ...o.fields];
      if (o.id === 'messages_send') fields.push({ name: 'body', type: 'object', about: 'The message, such as {"type": "text", "to": "6281200000001", "text": "Hello"}', required: true });
      for (const f of fields.filter((f) => f.required)) add(area, o.id, property(f));
      const optional = fields.filter((f) => !f.required).map(property);
      if (['POST', 'PUT', 'PATCH'].includes(o.verb) && o.fields.length) {
        optional.push({ displayName: 'Extra Fields (JSON)', name: EXTRA, type: 'json', default: '{}', description: 'Added to the request as it is, for a list from an expression or anything else the fields above cannot hold' });
      }
      if (optional.length) add(area, o.id, { displayName: 'Additional Fields', name: MORE, type: 'collection', placeholder: 'Add Field', default: {}, options: optional });
    }
  }
  return [...all, ...shared.values()];
};

export const PROPERTIES = properties();
