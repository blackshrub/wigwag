import { createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import type {
  IDataObject,
  IHookFunctions,
  IHttpRequestMethods,
  ILoadOptionsFunctions,
  INodeListSearchResult,
  INodeType,
  INodeTypeDescription,
  IWebhookFunctions,
  IWebhookResponseData,
} from 'n8n-workflow';
import { Wigwag } from './Wigwag.node';

const EVENTS: Array<[string, string]> = [
  ['message', 'Message Received or Sent'],
  ['message.ack', 'Message Delivered or Read'],
  ['message.state', 'Message Moved On'],
  ['message.failed', 'Message Failed'],
  ['message.reaction', 'Reaction'],
  ['message.edited', 'Message Edited'],
  ['message.revoked', 'Message Deleted for Everyone'],
  ['message.poll_vote', 'Poll Vote'],
  ['message.needs_approval', 'Message Needs Approval'],
  ['blast.completed', 'Blast Completed'],
  ['blast.paused', 'Blast Paused'],
  ['call.offer', 'Call Coming In'],
  ['call.ended', 'Call Ended'],
  ['call.recording', 'Call Recording Ready'],
  ['contact.opted_in', 'Contact Opted In'],
  ['contact.opted_out', 'Contact Opted Out'],
  ['device.connected', 'Device Connected'],
  ['device.disconnected', 'Device Disconnected'],
  ['device.logged_out', 'Device Logged Out'],
];

type Kept = { id?: string; secret?: string };

async function ask(this: IHookFunctions, method: IHttpRequestMethods, path: string, body?: IDataObject) {
  const { url } = await this.getCredentials<{ url: string }>('wigwagApi');
  const options = { method, url: `${url.replace(/\/+$/, '')}/v1/webhooks${path}`, body, json: true, returnFullResponse: true, ignoreHttpStatusErrors: [404] };
  return (await this.helpers.httpRequestWithAuthentication.call(this, 'wigwagApi', options as never)) as { statusCode: number; body: IDataObject };
}

export class WigwagTrigger implements INodeType {
  description: INodeTypeDescription = {
    displayName: 'Wigwag Trigger',
    name: 'wigwagTrigger',
    icon: 'file:wigwag.svg',
    group: ['trigger'],
    version: 1,
    subtitle: '={{$parameter["events"].join(", ")}}',
    description: 'Starts the workflow when something happens on WhatsApp',
    defaults: { name: 'Wigwag Trigger' },
    inputs: [],
    outputs: ['main'],
    credentials: [{ name: 'wigwagApi', required: true }],
    webhooks: [{ name: 'default', httpMethod: 'POST', responseMode: 'onReceived', path: 'webhook' }],
    properties: [
      {
        displayName: 'Wigwag must reach this n8n server. When both run on one computer, set WEBHOOK_URL of n8n to an address Wigwag can open.',
        name: 'notice',
        type: 'notice',
        default: '',
      },
      {
        displayName: 'Events',
        name: 'events',
        type: 'multiOptions',
        options: [{ name: 'Every Event', value: '*' }, ...EVENTS.map(([value, name]) => ({ name, value }))],
        default: ['message'],
        required: true,
      },
      {
        displayName: 'Device',
        name: 'device',
        type: 'resourceLocator',
        default: { mode: 'list', value: '' },
        description: 'The WhatsApp number to listen to. Every number when left empty.',
        modes: [
          { displayName: 'From List', name: 'list', type: 'list', typeOptions: { searchListMethod: 'devices' } },
          { displayName: 'By ID', name: 'id', type: 'string', placeholder: 'shop' },
        ],
      },
      {
        displayName: 'Options',
        name: 'options',
        type: 'collection',
        placeholder: 'Add Option',
        default: {},
        options: [
          { displayName: 'Only These Chats', name: 'chats', type: 'string', typeOptions: { multipleValues: true }, default: [], description: 'Phone numbers with country code, or addresses of groups' },
          { displayName: 'Skip Groups', name: 'skip_groups', type: 'boolean', default: true, description: 'Whether to leave out what happens in groups' },
          { displayName: 'Skip Own Messages', name: 'skip_own', type: 'boolean', default: true, description: 'Whether to leave out what this number sent itself. Turn it on when the workflow answers messages.' },
        ],
      },
    ],
  };

  methods = {
    listSearch: {
      async devices(this: ILoadOptionsFunctions, filter?: string): Promise<INodeListSearchResult> {
        return await new Wigwag().methods.listSearch.devices.call(this, filter);
      },
    },
  };

  webhookMethods = {
    default: {
      async checkExists(this: IHookFunctions): Promise<boolean> {
        const kept = this.getWorkflowStaticData('node') as Kept;
        if (!kept.id) return false;
        const there = await ask.call(this, 'GET', `/${encodeURIComponent(kept.id)}`);
        return there.statusCode === 200 && there.body.url === this.getNodeWebhookUrl('default');
      },
      async create(this: IHookFunctions): Promise<boolean> {
        const events = this.getNodeParameter('events') as string[];
        const device = this.getNodeParameter('device', '', { extractValue: true }) as string;
        const secret = randomBytes(32).toString('hex');
        const made = await ask.call(this, 'POST', '', {
          ...(this.getNodeParameter('options', {}) as IDataObject),
          url: this.getNodeWebhookUrl('default'),
          events: events.includes('*') ? [] : events,
          ...(device && { device }),
          secret,
        });
        const kept = this.getWorkflowStaticData('node') as Kept;
        kept.id = made.body.id as string;
        kept.secret = secret;
        return true;
      },
      async delete(this: IHookFunctions): Promise<boolean> {
        const kept = this.getWorkflowStaticData('node') as Kept;
        // One that is gone already is fine.
        if (kept.id) await ask.call(this, 'DELETE', `/${encodeURIComponent(kept.id)}`);
        delete kept.id;
        delete kept.secret;
        return true;
      },
    },
  };

  async webhook(this: IWebhookFunctions): Promise<IWebhookResponseData> {
    const request = this.getRequestObject();
    if (!request.rawBody) await request.readRawBody();
    const { secret } = this.getWorkflowStaticData('node') as Kept;
    const sent = Buffer.from(String(this.getHeaderData()['x-hub-signature-256'] ?? ''));
    const ours = Buffer.from(`sha256=${createHmac('sha256', secret ?? '').update(request.rawBody).digest('hex')}`);
    if (!secret || sent.length !== ours.length || !timingSafeEqual(sent, ours)) {
      this.getResponseObject().status(401).json({ message: 'The signature does not fit' });
      return { noWebhookResponse: true };
    }
    return { workflowData: [this.helpers.returnJsonArray(this.getBodyData())] };
  }
}
