// Tries the packed nodes in a real n8n, next to a gateway with practice phones. Needs Docker and `npm pack` before it.
//   node try.mjs [image of the gateway]
import { execFileSync } from 'node:child_process';
import { readdirSync, readFileSync } from 'node:fs';
import assert from 'node:assert/strict';

const image = process.argv[2] ?? 'ghcr.io/blackshrub/wigwag';
const docker = (...args) => execFileSync('docker', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const name = `wigwag-try-n8n-${process.pid}`;
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const until = async (what, ask, seconds = 90) => {
  for (let n = 0; n < seconds * 4; n++) {
    const found = await ask().catch(() => undefined);
    if (found) return found;
    await sleep(250);
  }
  throw new Error(`${what} did not happen within ${seconds} seconds`);
};

let cookie = '';
let at = '';
const n8n = async (method, path, body) => {
  const answer = await fetch(at + path, { method, headers: { 'Content-Type': 'application/json', cookie }, body: body && JSON.stringify(body) });
  cookie = answer.headers.getSetCookie().map((c) => c.split(';')[0]).join('; ') || cookie;
  const text = await answer.text();
  if (!answer.ok) throw new Error(`${method} ${path}: ${answer.status} ${text.slice(0, 600)}`);
  const read = JSON.parse(text);
  return read.data ?? read;
};

const node = (name, type, parameters, more = {}) => ({ id: crypto.randomUUID(), name, type, typeVersion: 1, position: [0, 0], parameters, ...more });
const chain = (...nodes) => Object.fromEntries(nodes.slice(0, -1).map((n, i) => [n.name, { main: [[{ node: nodes[i + 1].name, type: 'main', index: 0 }]] }]));

try {
  docker('network', 'create', name);
  docker('run', '-d', '--name', `${name}-gateway`, '--network', name, '--network-alias', 'gateway', image, '--demo');
  const env = ['N8N_DIAGNOSTICS_ENABLED=false', 'N8N_VERSION_NOTIFICATIONS_ENABLED=false', 'N8N_SECURE_COOKIE=false', 'WEBHOOK_URL=http://n8n:5678/'];
  docker('run', '-d', '--name', `${name}-n8n`, '--network', name, '--network-alias', 'n8n', '-p', '127.0.0.1::5678', ...env.flatMap((e) => ['-e', e]), '--entrypoint', 'sleep', 'n8nio/n8n', 'infinity');
  const pack = readdirSync('.').find((f) => f.endsWith('.tgz'));
  docker('cp', pack, `${name}-n8n:/tmp/wigwag.tgz`);
  docker('exec', `${name}-n8n`, 'sh', '-c', 'mkdir -p ~/.n8n/nodes && cd ~/.n8n/nodes && npm i --silent --legacy-peer-deps /tmp/wigwag.tgz');
  docker('exec', '-d', `${name}-n8n`, 'sh', '-c', 'n8n start > /tmp/n8n.log 2>&1');
  at = `http://${docker('port', `${name}-n8n`, '5678')}`;
  await until('n8n starts', () => n8n('GET', '/rest/settings'));
  await n8n('POST', '/rest/owner/setup', { email: 'test@example.com', firstName: 'T', lastName: 'T', password: 'Made-up-123' });

  const key = docker('exec', `${name}-gateway`, 'cat', '/data/api-key');
  const gateway = (method, path, body) =>
    JSON.parse(docker('exec', `${name}-n8n`, 'node', '-e', `fetch('http://gateway:3000/v1${path}',{method:'${method}',headers:{Authorization:'Bearer ${key}','Content-Type':'application/json'}${body ? `,body:${JSON.stringify(JSON.stringify(body))}` : ''}}).then(r=>r.text()).then(t=>console.log(t))`) || '{}');
  gateway('POST', '/devices', { id: 'shop' });
  gateway('GET', '/devices/shop/qr');
  await until('the practice phone links', async () => gateway('GET', '/devices/shop').state === 'logged_in');

  const made = await n8n('POST', '/rest/credentials', { name: 'Wigwag', type: 'wigwagApi', data: { url: 'http://gateway:3000/', key } });
  const tested = await n8n('POST', '/rest/credentials/test', { credentials: { id: made.id, name: 'Wigwag', type: 'wigwagApi', data: { url: 'http://gateway:3000/', key } } });
  assert.equal(tested.status, 'OK', JSON.stringify(tested));
  const credentials = { wigwagApi: { id: made.id, name: 'Wigwag' } };
  const wigwag = (name, operation, parameters = {}) =>
    node(name, 'n8n-nodes-wigwag.wigwag', { resource: operation.split('_')[0], operation, device: { __rl: true, mode: 'id', value: 'shop' }, ...parameters }, { credentials });
  const start = async (name, nodes) => {
    const flow = await n8n('POST', '/rest/workflows', { name, nodes, connections: chain(...nodes), settings: { executionOrder: 'v1' } });
    await n8n('POST', `/rest/workflows/${flow.id}/activate`, { versionId: flow.versionId });
    return flow.id;
  };
  const runs = async (id) => (await n8n('GET', `/rest/executions?filter=${encodeURIComponent(JSON.stringify({ workflowId: id }))}`)).results;

  const heard = await start('Hears', [
    node('Trigger', 'n8n-nodes-wigwag.wigwagTrigger', { events: ['message'], device: { __rl: true, mode: 'id', value: 'shop' }, options: { skip_own: true } }, { credentials, webhookId: crypto.randomUUID() }),
    node('End', 'n8n-nodes-base.noOp', {}),
  ]);
  const hook = await until('the trigger registers itself', async () => gateway('GET', '/webhooks')[0], 15);
  assert.deepEqual([hook.device, hook.events, hook.skip_own], ['shop', ['message'], true]);

  const later = new Date(Date.now() + 86_400_000).toISOString();
  const picture = readFileSync('../../site/public/og.png', 'base64');
  const sends = await start('Sends', [
    node('Start', 'n8n-nodes-base.webhook', { path: 'go', responseMode: 'lastNode', responseData: 'allEntries' }, { typeVersion: 2, webhookId: crypto.randomUUID() }),
    wigwag('Text', 'messages_send_text', { to: '6281200000001', text: 'Hello from n8n', more: { wait_seconds: 5, metadata: '{"order": 7}', extra_json: '{"link_preview": false}' } }),
    wigwag('Later', 'messages_send_text', { to: '6281200000001', text: 'Later', more: { send_at: later } }),
    wigwag('Poll', 'messages_send_poll', { to: '6281200000001', question: 'Which day?', options: ['Friday', 'Saturday, late'] }),
    wigwag('Any', 'messages_send', { body: '{"type": "text", "to": "6281200000001", "text": "Any kind"}' }),
    node('Make', 'n8n-nodes-base.code', { jsCode: `return [{ json: {}, binary: { data: await this.helpers.prepareBinaryData(Buffer.from('${picture}', 'base64'), 'picture.png') } }];` }, { typeVersion: 2 }),
    wigwag('Picture', 'messages_send_image', { to: '6281200000001', file: 'data', more: { caption: 'A picture' } }),
    wigwag('Back', 'messages_file', { in_id: '={{ $json.id }}' }),
    wigwag('Many', 'messages_list', { more: { from_me: true } }),
  ]);
  const answer = await until('the workflow answers', async () => {
    const found = await fetch(`${at}/webhook/go`);
    const text = await found.text();
    if (found.status === 404) return undefined;
    return { status: found.status, all: JSON.parse(text) };
  });
  if (answer.status !== 200) {
    const [failed] = await runs(sends);
    const { data } = await n8n('GET', `/rest/executions/${failed.id}`);
    throw new Error(`the workflow stopped: ${JSON.stringify(JSON.parse(data).filter((x) => typeof x === 'string' && x.length > 12)).slice(0, 1500)}`);
  }
  const by = Object.fromEntries(answer.all.map((m) => [m.text ?? m.kind, m]));
  assert.deepEqual(answer.all.map((m) => m.text).sort(), ['A picture', 'Any kind', 'Hello from n8n', 'Later', 'Which day?']);
  assert.deepEqual(by['Hello from n8n'].metadata, { order: 7 });
  assert.equal(by.Later.send_at, Math.floor(Date.parse(later) / 1000));
  assert.deepEqual(by['Which day?'].content.options, ['Friday', 'Saturday, late']);

  const run = await until('the trigger hears an answer', async () => (await runs(heard)).find((r) => r.status === 'success'));
  assert.ok(run);
  console.log('ok: the key works, 5 messages and a file went out, an answer started a workflow');
} catch (error) {
  try { console.log(docker('exec', `${name}-n8n`, 'tail', '-n', '15', '/tmp/n8n.log')); } catch {}
  throw error;
} finally {
  if (process.env.KEEP) console.log(`${name} stays, n8n is at ${at}`);
  else for (const end of ['gateway', 'n8n']) try { docker('rm', '-f', '-v', `${name}-${end}`); } catch {}
  if (!process.env.KEEP) try { docker('network', 'rm', name); } catch {}
}
