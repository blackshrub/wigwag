import type {
  IDataObject,
  IExecuteFunctions,
  IHttpRequestOptions,
  ILoadOptionsFunctions,
  INodeExecutionData,
  INodeListSearchResult,
  INodeType,
  INodeTypeDescription,
  JsonObject,
} from 'n8n-workflow';
import { NodeApiError, NodeOperationError } from 'n8n-workflow';
import { EXTRA, type Field, isFile, isJson, isTime, MORE, OPERATIONS, type Operation, PROPERTIES } from './describe';

/** Reads the value of a field as the gateway takes it. Nothing means that it was left empty. */
async function taken(this: IExecuteFunctions, item: number, f: Field, value: unknown): Promise<unknown> {
  if (value === undefined || value === null || value === '') return undefined;
  if (isTime(f)) {
    const at = typeof value === 'number' || /^\d+$/.test(String(value)) ? Number(value) : Date.parse(String(value)) / 1000;
    if (Number.isNaN(at)) throw new NodeOperationError(this.getNode(), `"${f.name}" holds "${String(value)}", which is not a time`, { itemIndex: item });
    // Milliseconds, as JavaScript counts them, would be a year far away.
    return Math.floor(at > 1e11 ? at / 1000 : at);
  }
  if (isFile(f) && typeof value === 'string') {
    if (/^https?:\/\//.test(value)) return { url: value };
    const binary = this.getInputData()[item].binary?.[value];
    if (binary) {
      const bytes = await this.helpers.getBinaryDataBuffer(item, value);
      return { base64: bytes.toString('base64'), ...(binary.fileName && { name: binary.fileName }), ...(binary.mimeType && { mime: binary.mimeType }) };
    }
    if (/^[0-9a-f]{64}$/.test(value)) return { id: value };
    throw new NodeOperationError(this.getNode(), `The item has no file in the binary field "${value}"`, {
      itemIndex: item,
      description: 'Give the name of a binary field, an address that starts with http, or the ID of a file Wigwag has.',
    });
  }
  if (isJson(f) && typeof value === 'string') {
    try {
      const read = JSON.parse(value) as unknown;
      return !f.required && read && typeof read === 'object' && !Object.keys(read).length ? undefined : read;
    } catch {
      throw new NodeOperationError(this.getNode(), `"${f.name}" is not valid JSON`, { itemIndex: item });
    }
  }
  if (Array.isArray(value) && !value.length && !f.required) return undefined;
  return value;
}

async function one(this: IExecuteFunctions, item: number, o: Operation, base: string): Promise<INodeExecutionData[]> {
  const more = this.getNodeParameter(MORE, item, {}) as IDataObject;
  const of = async (f: Field) => await taken.call(this, item, f, f.required ? this.getNodeParameter(f.name, item) : more[f.name]);
  let path = o.path;
  if (path.includes('{device}')) {
    const device = this.getNodeParameter('device', item, '', { extractValue: true }) as string;
    if (!device) throw new NodeOperationError(this.getNode(), 'No device is chosen', { itemIndex: item });
    path = path.replace('{device}', encodeURIComponent(device));
  }
  for (const f of o.in) path = path.replace(`{${f.name}}`, encodeURIComponent(String(this.getNodeParameter(`in_${f.name}`, item))));

  const qs: IDataObject = {};
  for (const f of o.query) {
    const value = await of(f);
    if (value !== undefined) qs[f.name] = value as string;
  }
  let body: IDataObject = {};
  for (const f of o.fields) {
    const value = await of(f);
    if (value !== undefined) body[f.name] = value as IDataObject;
  }
  if (o.id === 'messages_send') body = (await of({ name: 'body', type: 'object', about: '', required: true })) as IDataObject;
  if (more[EXTRA]) body = { ...body, ...((await taken.call(this, item, { name: EXTRA, type: 'object', about: '' }, more[EXTRA])) as IDataObject) };

  const options: IHttpRequestOptions = {
    method: o.verb,
    url: base + path,
    qs,
    headers: {},
    ignoreHttpStatusErrors: true,
    returnFullResponse: true,
    encoding: 'arraybuffer',
  };
  if (o.verb !== 'GET' && Object.keys(body).length) options.body = body;
  // A node that n8n runs again after a lost answer repeats its key, and the gateway does not send the message twice.
  const run = this.getExecutionId();
  if (o.scope === 'send' && o.verb === 'POST' && run) {
    const turn = String(this.getWorkflowDataProxy(item).$runIndex);
    options.headers!['Idempotency-Key'] = `n8n-${run}-${this.getNode().id}-${turn}-${item}`;
  }
  const answer = (await this.helpers.httpRequestWithAuthentication.call(this, 'wigwagApi', options)) as {
    statusCode: number;
    headers: Record<string, string | undefined>;
    body: ArrayBuffer | Buffer;
  };
  const bytes = Buffer.from(answer.body as ArrayBuffer);
  const type = (answer.headers['content-type'] ?? '').split(';')[0];
  const pairedItem = { item };
  if (type !== 'application/json') {
    if (answer.statusCode >= 400) {
      throw new NodeApiError(this.getNode(), { message: bytes.toString('utf8').slice(0, 300) }, { itemIndex: item, httpCode: String(answer.statusCode) });
    }
    if (!bytes.length) return [{ json: { ok: true }, pairedItem }];
    const name = /filename="([^"]+)"/.exec(answer.headers['content-disposition'] ?? '')?.[1];
    return [{ json: {}, binary: { data: await this.helpers.prepareBinaryData(bytes, name, type) }, pairedItem }];
  }
  const json = JSON.parse(bytes.toString('utf8')) as IDataObject | IDataObject[];
  if (answer.statusCode >= 400) {
    const why = (json as { error?: { code?: string; message?: string } }).error;
    throw new NodeApiError(this.getNode(), json as JsonObject, { itemIndex: item, httpCode: String(answer.statusCode), message: why?.message, description: why?.code });
  }
  // A list becomes one item for each entry, which is what the next node expects.
  const lists = Array.isArray(json) ? [json] : Object.values(json).filter(Array.isArray);
  const many = Array.isArray(json) || (o.verb === 'GET' && /^(List|Search)\b/.test(o.about) && lists.length === 1);
  if (!many) return [{ json: json as IDataObject, pairedItem }];
  return (lists[0] as unknown[]).map((entry) => ({
    json: entry && typeof entry === 'object' ? (entry as IDataObject) : { value: entry as string },
    pairedItem,
  }));
}

export class Wigwag implements INodeType {
  description: INodeTypeDescription = {
    displayName: 'Wigwag',
    name: 'wigwag',
    icon: 'file:wigwag.svg',
    group: ['output'],
    version: 1,
    subtitle: '={{$parameter["operation"].replace(/_/g, " ")}}',
    description: 'Send and read WhatsApp messages with your own Wigwag gateway',
    defaults: { name: 'Wigwag' },
    usableAsTool: true,
    inputs: ['main'],
    outputs: ['main'],
    credentials: [{ name: 'wigwagApi', required: true }],
    properties: PROPERTIES,
  };

  methods = {
    listSearch: {
      async devices(this: ILoadOptionsFunctions, filter?: string): Promise<INodeListSearchResult> {
        const { url } = await this.getCredentials<{ url: string }>('wigwagApi');
        const options = { url: `${url.replace(/\/+$/, '')}/v1/devices`, json: true };
        const { devices } = (await this.helpers.httpRequestWithAuthentication.call(this, 'wigwagApi', options)) as {
          devices: Array<{ id: string; name?: string; jid?: string }>;
        };
        const results = devices.map((d) => ({ name: [d.id, d.name, d.jid?.split(/[:@]/)[0]].filter(Boolean).join(', '), value: d.id }));
        const wanted = filter?.toLowerCase();
        return { results: wanted ? results.filter((r) => r.name.toLowerCase().includes(wanted)) : results };
      },
    },
  };

  async execute(this: IExecuteFunctions): Promise<INodeExecutionData[][]> {
    const { url } = await this.getCredentials<{ url: string }>('wigwagApi');
    const out: INodeExecutionData[] = [];
    for (let item = 0; item < this.getInputData().length; item++) {
      try {
        const o = OPERATIONS.get(this.getNodeParameter('operation', item) as string);
        if (!o) throw new NodeOperationError(this.getNode(), 'This version of the node does not know the operation', { itemIndex: item });
        out.push(...(await one.call(this, item, o, url.replace(/\/+$/, ''))));
      } catch (error) {
        if (!this.continueOnFail()) throw error;
        out.push({ json: { error: (error as Error).message }, pairedItem: { item } });
      }
    }
    return [out];
  }
}
