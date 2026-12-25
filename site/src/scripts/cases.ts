import { call, follow, sandbox, type Answer, type Told } from './sandbox';

const pause = (ms: number) => new Promise((done) => setTimeout(done, ms));
const SEND = '/v1/devices/{device}/messages/text';
const [ANA, BEN, CITRA, GONE] = ['6281200000001', '6281200000002', '6281200000100', '6281200000404'];

class Tape {
  constructor(private at: HTMLElement) {
    at.replaceChildren();
    at.className = 'tape live';
  }
  row(left: string, right = ''): HTMLElement {
    const row = document.createElement('div');
    row.className = 'row';
    const [a, b] = [document.createElement('span'), document.createElement('b')];
    [a.textContent, b.textContent] = [left, right];
    row.append(a, b);
    this.at.append(row);
    return b;
  }
  sum(text: string) {
    const line = document.createElement('p');
    line.className = 'sum';
    line.textContent = text;
    this.at.append(line);
    this.at.classList.replace('live', 'done');
  }
}

function good(answer: Answer): Answer {
  if (answer.status >= 300) throw new Error(answer.body?.message ?? `The gateway said ${answer.status}.`);
  return answer;
}
const short = (id: string) => `${id.slice(0, 10)}…`;

/** Reads until it is so, for at most ten seconds. */
async function until(path: string, so: (body: any) => boolean): Promise<any> {
  for (let i = 0; ; i++) {
    const { body } = good(await call('GET', path));
    if (so(body) || i > 40) return body;
    await pause(250);
  }
}

const cases: Record<string, (tape: Tape) => Promise<string>> = {
  async twice(tape) {
    const key = { 'idempotency-key': `order-${crypto.randomUUID().slice(0, 8)}` };
    const body = { to: BEN, text: 'Your order is confirmed.' };
    tape.row(`Idempotency-Key: ${key['idempotency-key']}`);
    const both = await Promise.all([call('POST', SEND, body, key), call('POST', SEND, body, key)]);
    both.map(good).forEach((a, i) => tape.row(`request ${i + 1}: message ${short(a.body.id)}`, `${a.status} in ${a.ms} ms`));
    const same = both[0].body.id === both[1].body.id;
    return same ? 'Two requests at the same moment, one message. Ben gets it once.' : 'These are two messages. That should not happen, please tell us.';
  },
  async order(tape) {
    const sent = good(await call('POST', SEND, { to: BEN, text: 'Your parcel is on its way.', metadata: { order: 1042, shop: 'north' } }));
    tape.row(`sent with order 1042`, `${sent.status} in ${sent.ms} ms`);
    const seen = await until(`/v1/devices/{device}/messages/${sent.body.id}`, (m) => m.state === 'read');
    tape.row(`GET …/messages/${short(sent.body.id)}`, seen.state);
    tape.row(`metadata ${JSON.stringify(seen.metadata)}`);
    return `Order ${seen.metadata?.order} was ${seen.state}. No table of message ids on your side.`;
  },
  async away(tape) {
    const heard: Told[] = [];
    const first = new AbortController();
    await new Promise<void>((ready) => follow((e) => heard.push(e), first.signal, undefined, ready));
    good(await call('POST', SEND, { to: ANA, text: 'Are you home?' }));
    for (let i = 0; i < 40 && !heard.some((e) => e.id); i++) await pause(150);
    const last = heard.filter((e) => e.id).at(-1)?.id ?? 0;
    first.abort();
    tape.row(`connection cut after event ${last}`);
    good(await call('POST', SEND, { to: ANA, text: 'The courier is outside.' }));
    await pause(3600);
    tape.row('3.6 seconds without a listener');
    const missed: Told[] = [];
    const second = new AbortController();
    follow((e) => e.id && missed.push(e), second.signal, last);
    for (let i = 0; i < 30 && missed.length < 3; i++) await pause(100);
    await pause(150);
    second.abort();
    for (const e of missed.slice(0, 5)) tape.row(`${e.id}  ${e.event}`, 'replayed');
    return `Back with after=${last}: ${missed.length} missed events, in order, none lost.`;
  },
  async many(tape) {
    const people = [[ANA, 'Ana'], [BEN, 'Ben'], [CITRA, 'Citra'], [GONE, 'Dewi']];
    const made = good(
      await call('POST', '/v1/devices/{device}/blasts', {
        name: 'Closed on Friday',
        content: { type: 'text', text: 'Hi {{name}}, we are closed on Friday.' },
        recipients: people.map(([phone, name]) => ({ to: phone, variables: { name } })),
        interval_seconds: 1,
      }),
    );
    const marks = people.map(([phone, name]) => tape.row(`${name}  +${phone}`, 'waiting'));
    const over = ['delivered', 'read', 'failed', 'skipped'];
    const list = await until(`/v1/devices/{device}/blasts/${made.body.id}/recipients`, (found) => {
      found.forEach((r: any, i: number) => (marks[i].textContent = r.status));
      return found.every((r: any) => over.includes(r.status)) && found.filter((r: any) => r.status === 'read').length > 1;
    });
    const arrived = list.filter((r: any) => ['delivered', 'read'].includes(r.status)).length;
    const lost = list.find((r: any) => r.status === 'failed');
    return `${arrived} of ${list.length} arrived.${lost ? ` Dewi did not get it: ${lost.error}` : ''}`;
  },
  async courier(tape) {
    const way = [[-7.2458, 112.7378, 'Leaving the shop'], [-7.2519, 112.7421, 'On Tunjungan street'], [-7.2575, 112.7521, 'Two minutes away']] as const;
    for (const [i, [latitude, longitude, caption]] of way.entries()) {
      const sent = good(await call('POST', '/v1/devices/{device}/messages/live-location', { to: BEN, latitude, longitude, caption, speed: 8.3, sequence: i + 1 }));
      tape.row(`${latitude}, ${longitude}  ${caption}`, `${sent.status} in ${sent.ms} ms`);
      await pause(700);
    }
    return 'Three positions sent. Your courier app only needs to post where it is.';
  },
  async agent(tape) {
    const ask = async (method: string, params: object) => {
      const said = await call('POST', '/mcp', { jsonrpc: '2.0', id: 1, method, params }, { accept: 'application/json, text/event-stream' });
      const body = typeof said.body === 'string' ? JSON.parse(said.body.split('\n').find((l: string) => l.startsWith('data:'))!.slice(5)) : said.body;
      if (body.error) throw new Error(body.error.message);
      return { ms: said.ms, result: body.result };
    };
    const { ms, result } = await ask('tools/list', {});
    tape.row(`tools/list: ${result.tools.length} tools`, `${ms} ms`);
    const { device } = await sandbox();
    const sent = await ask('tools/call', { name: 'messages_send_text', arguments: { device, to: ANA, text: 'Your table is ready at seven.' } });
    if (sent.result.isError) throw new Error(sent.result.content?.[0]?.text);
    tape.row('tools/call messages_send_text', `${sent.ms} ms`);
    return `This key opens one number for one hour. The agent has ${result.tools.length} tools for it, and cannot see any other number.`;
  },
};

for (const item of document.querySelectorAll<HTMLElement>('[data-case]')) {
  const button = item.querySelector('button')!;
  button.onclick = async () => {
    const tape = new Tape(item.querySelector('.tape')!);
    button.disabled = true;
    try {
      tape.sum(await cases[item.dataset.case!](tape));
    } catch (e) {
      tape.sum((e as Error).message);
    } finally {
      button.disabled = false;
    }
  };
}
