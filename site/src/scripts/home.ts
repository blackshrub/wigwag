import { call, copy, curl, follow, paint, sandbox, type Told } from './sandbox';

const get = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const form = get<HTMLFormElement>('send');
const button = form.querySelector('button')!;
const [text, said, phone, talk, events] = [get<HTMLInputElement>('text'), get('said'), get('phone'), get('talk'), get('events')];
const stations = [...document.querySelectorAll<HTMLElement>('.stations li')];
const ORDER = ['queued', 'sending', 'accepted', 'delivered', 'read'];
const path = '/v1/devices/{device}/messages/text';

const chosen = () => form.querySelector<HTMLInputElement>('input[name=to]:checked')!;
const body = () => ({ to: chosen().value, text: text.value, metadata: { order: 1042 } });
const shown = (device = 'shop') => curl('POST', path.replace('{device}', device), body());
const span = (ms: number) => (ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`);

function bubble(words: string, mine: boolean) {
  const item = document.createElement('li');
  item.textContent = words;
  item.style.cssText = `max-width:84%;padding:8px 12px;border-radius:14px;font-size:.9375rem;line-height:1.35;overflow-wrap:anywhere;animation:pop .3s cubic-bezier(.2,.9,.3,1.2);${
    mine ? 'align-self:flex-end;background:#cfe9d6' : 'align-self:flex-start;background:#fff'
  }`;
  talk.append(item);
}

let stop = new AbortController();
let round = 0;

function raise(state: string, at: number, note?: string) {
  const mark = stations.find((s) => s.dataset.state === state);
  if (!mark || mark.classList.contains('up')) return;
  mark.classList.add(note ? 'no' : 'up');
  mark.querySelector('time')!.textContent = note ?? span(at);
}

function say(words: string, bad = false, again = false) {
  said.textContent = words;
  said.classList.toggle('no', bad);
  if (!again) return;
  const fresh = document.createElement('button');
  fresh.type = 'button';
  fresh.textContent = 'Use a fresh number';
  fresh.onclick = async () => {
    stop.abort();
    await sandbox(true);
    clear();
    say('This is a new number. Send away.');
  };
  said.append(' ', fresh);
}

function clear() {
  for (const s of stations) {
    s.classList.remove('up', 'no');
    s.querySelector('time')!.textContent = '';
  }
  phone.dataset.face = 'idle';
  talk.replaceChildren();
}

function log(at: number, name: string, value: unknown) {
  const item = document.createElement('li');
  item.innerHTML = `<time>${span(at)}</time><span>${name} ${paint(JSON.stringify(value))}</span>`;
  events.append(item);
  events.scrollTop = events.scrollHeight;
}

async function send() {
  const mine = ++round;
  stop.abort();
  stop = new AbortController();
  clear();
  events.replaceChildren();
  const [name, words, to] = [chosen().dataset.name!, text.value, chosen().value];
  const wire = body();
  get('note').textContent = words;
  button.disabled = true;
  const hills = document.querySelector('.stations')!;
  if (hills.getBoundingClientRect().bottom > innerHeight + 40) hills.scrollIntoView({ block: 'end', behavior: 'smooth' });
  say('Asking the gateway…');
  let begin = 0;
  let id = '';
  const early: Told[] = [];
  const hear = (event: Told) => {
    if (mine !== round) return;
    if (!id) return void early.push(event);
    const at = Math.round(performance.now() - begin);
    if (event.event === 'message.state' && event.ids?.includes(id)) {
      const state: string = event.data.state;
      log(at, 'message.state', event.data);
      if (state === 'failed') return failed(event.data);
      for (const earlier of ORDER.slice(0, ORDER.indexOf(state) + 1)) raise(earlier, at);
      if (state === 'accepted') say(to.endsWith('200') ? 'Accepted. The phone is off, so it stays there, and Wigwag says exactly that.' : 'WhatsApp has it.');
      if (state === 'delivered') {
        phone.dataset.face = 'note';
        say(to.endsWith('100') ? `${name} has it and has not opened it.` : `It is on ${name}'s phone.`);
      }
      if (state === 'read') {
        bubble(words, false);
        phone.dataset.face = 'chat';
        say(`${name} read it after ${span(at)}.`);
      }
    } else if (event.event === 'message' && !event.data.is_from_me) {
      const answer = event.data.body ?? event.data.text ?? '';
      bubble(answer, true);
      log(at, 'message', { from: name, body: answer });
      say(`${name} wrote back. Your server gets this as a webhook.`);
    }
  };
  try {
    await new Promise<void>((ready, no) => {
      sandbox().catch(no);
      follow(hear, stop.signal, undefined, ready);
    });
    begin = performance.now();
    const answer = await call('POST', path, wire);
    if (mine !== round) return;
    if (answer.status >= 300) throw new Error(answer.body?.message ?? 'The gateway did not take it.');
    id = answer.body.id;
    get('took').textContent = `${answer.status} in ${answer.ms} ms`;
    const { id: _, state, chat, text: said, metadata } = answer.body;
    get('answered').innerHTML = paint({ id, state, chat, text: said, metadata });
    raise('queued', answer.ms);
    say('On disk. A crash cannot lose it now.');
    early.splice(0).forEach(hear);
  } catch (e) {
    say((e as Error).message, true);
  } finally {
    button.disabled = false;
  }
}

function failed(data: any) {
  const reason: string = data.error ?? data.reason ?? data.error_code;
  raise('accepted', 0, 'refused');
  get('none').textContent = data.error_code === 'NOT_ON_WHATSAPP' ? 'Nobody uses WhatsApp on this number.' : 'Nothing arrived here.';
  phone.dataset.face = 'none';
  const held = data.error_code !== 'NOT_ON_WHATSAPP';
  say(held ? `${reason} Wigwag now holds back new chats, so the number is not hurt further.` : reason, true, held);
}

form.addEventListener('submit', (e) => {
  e.preventDefault();
  send();
});
form.addEventListener('input', () => {
  get('asked').innerHTML = paint(shown());
  get('owner').textContent = `${chosen().dataset.name}'s phone`;
});
get('asked').innerHTML = paint(shown());
get('copy').onclick = async () => {
  const guest = await sandbox();
  copy(curl('POST', path.replace('{device}', guest.device), body()).replace('$KEY', guest.key), get('copy'));
};
get('clock').textContent = new Date().toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' });
// The sandbox is made at the first sign of interest, so that Send answers at once.
form.addEventListener('pointerenter', () => void sandbox().catch(() => {}), { once: true });
form.addEventListener('focusin', () => void sandbox().catch(() => {}), { once: true });
