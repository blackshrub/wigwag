import { copy, curl, paint, reason, visitor, type Told } from './sandbox';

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

/** The message this page follows. Kept for the tab, so that a reload or a look at the API does not lose it. */
interface Last { id: string; to: string; name: string; words: string; at: number }
const LAST = 'wigwag-last';
const [shop, eka] = [visitor(), visitor('-eka')];
const line = (to: string) => (to.endsWith('463') ? eka : shop);
let stop = new AbortController();
let last: Last | undefined;
let answered = false;
/** The time shown last. A story counts on the clock of the server, live steps on this one, and time never runs back. */
let latest = 0;

function raise(state: string, at: number) {
  const mark = stations.find((s) => s.dataset.state === state);
  if (!mark || mark.classList.contains('up')) return;
  mark.classList.add('up');
  mark.querySelector('time')!.textContent = span(at);
}

function say(words: string, bad = false, again?: ReturnType<typeof visitor>) {
  said.textContent = words;
  said.classList.toggle('no', bad);
  if (!again) return;
  const fresh = document.createElement('button');
  fresh.type = 'button';
  fresh.textContent = 'Use a fresh number';
  fresh.onclick = async () => {
    stop.abort();
    await again.sandbox(true);
    clear();
    say('This is a new number. Send away.');
  };
  said.append(' ', fresh);
}

function clear() {
  for (const s of stations) {
    s.classList.remove('up', 'no');
    s.querySelector('time')!.textContent = '';
    if (s.dataset.state === 'accepted') s.querySelector('b')!.textContent = 'Accepted';
  }
  phone.dataset.face = 'idle';
  talk.replaceChildren();
  events.replaceChildren();
  answered = false;
  latest = 0;
  last = undefined;
  sessionStorage.removeItem(LAST);
}

function log(at: number, name: string, value: unknown) {
  const item = document.createElement('li');
  item.innerHTML = `<time>${span(at)}</time><span>${name} ${paint(JSON.stringify(value))}</span>`;
  events.append(item);
  events.scrollTop = events.scrollHeight;
}

/** The message got this far. Told live, or by its story after the page was away, so it may come twice. */
function reach(state: string, at: number, data: any) {
  const { to, name, words } = last!;
  const mark = stations.find((s) => s.dataset.state === (state === 'failed' ? 'accepted' : state));
  if (!mark || mark.classList.contains('up') || mark.classList.contains('no')) return;
  at = latest = Math.max(at, latest);
  if (state !== 'queued') log(at, 'message.state', data);
  if (state === 'failed') return failed(data);
  for (const earlier of ORDER.slice(0, ORDER.indexOf(state) + 1)) raise(earlier, at);
  if (state === 'queued') say('On disk. A crash cannot lose it now.');
  if (state === 'accepted') say(to.endsWith('200') ? 'Accepted. The phone is off, so it stays there, and Wigwag says exactly that.' : `Accepted. Next stop: ${name}'s phone.`);
  if (state === 'delivered') {
    phone.dataset.face = 'note';
    say(to.endsWith('100') ? `${name} has it and has not opened it.` : `It is on ${name}'s phone.`);
  }
  if (state === 'read') {
    bubble(words, false);
    phone.dataset.face = 'chat';
    say(`${name} read it after ${span(at)}.`);
  }
}

function reply(answer: string, at: number) {
  if (answered) return;
  answered = true;
  at = Math.max(at, latest);
  bubble(answer, true);
  log(at, 'message', { from: last!.name, body: answer });
  say(`${last!.name} wrote back: "${answer}" Your server gets this as a webhook.`);
}

/** What happened while nobody listened: the steps from its story, and the answer from the chat. */
async function catchUp(mine: Last) {
  const { call } = line(mine.to);
  const story = await call('GET', `/v1/devices/{device}/messages/${mine.id}/story`);
  if (mine !== last || story.status >= 300) return;
  const { message, steps } = story.body;
  for (const step of steps) reach(step.state, step.after_ms, { id: mine.id, state: step.state, error: message.error ?? undefined, error_code: message.error_code ?? undefined });
  if (message.state !== 'read' || answered) return;
  const chat = await call('GET', `/v1/devices/{device}/messages?chat=${mine.to}&limit=5`);
  const found = chat.body.messages?.find((m: any) => m.reply_to === mine.id);
  if (found && mine === last) reply(found.text, (found.created_at - message.created_at) * 1000);
}

function listen(mine: () => Last | undefined, early: Told[], ready: () => void, to: string) {
  const hear = (event: Told) => {
    const it = mine();
    if (!it) return void early.push(event);
    if (it !== last) return;
    const at = Date.now() - it.at;
    if (event.event === 'message.state' && event.ids?.includes(it.id)) reach(event.data.state, at, event.data);
    else if (event.event === 'message' && !event.data.is_from_me && JSON.stringify(event.data).includes(it.id)) reply(event.data.body ?? event.data.text ?? '', at);
  };
  line(to).follow(hear, stop.signal, undefined, () => {
    ready();
    const it = mine();
    if (it) catchUp(it).catch(() => {});
  });
  return hear;
}

function show(message: any) {
  const { id, state, chat, text: words, metadata } = message;
  get('answered').innerHTML = paint({ id, state, chat, text: words, metadata });
}

async function send() {
  stop.abort();
  stop = new AbortController();
  clear();
  const signal = stop.signal;
  const [name, words, to] = [chosen().dataset.name!, text.value, chosen().value];
  const wire = body();
  get('note').textContent = words;
  button.disabled = true;
  const hills = document.querySelector('.stations')!;
  if (hills.getBoundingClientRect().bottom > innerHeight + 40) hills.scrollIntoView({ block: 'end', behavior: 'smooth' });
  say('Asking the gateway…');
  let mine: Last | undefined;
  const early: Told[] = [];
  try {
    let hear!: (event: Told) => void;
    await new Promise<void>((ready, no) => {
      line(to).sandbox().catch(no);
      hear = listen(() => mine, early, ready, to);
    });
    const at = Date.now();
    const answer = await line(to).call('POST', path, wire);
    if (signal.aborted) return;
    get('took').textContent = `${answer.status} in ${answer.ms} ms`;
    if (answer.status >= 300) {
      get('answered').innerHTML = paint(answer.body);
      throw new Error(reason(answer.body) ?? 'The gateway did not take it.');
    }
    last = mine = { id: answer.body.id, to, name, words, at };
    sessionStorage.setItem(LAST, JSON.stringify(mine));
    show(answer.body);
    reach('queued', answer.ms, {});
    early.splice(0).forEach(hear);
  } catch (e) {
    say((e as Error).message, true);
  } finally {
    button.disabled = false;
  }
}

function failed(data: any) {
  const why: string = data.error ?? data.reason ?? data.error_code;
  const mark = stations.find((s) => s.dataset.state === 'accepted')!;
  mark.classList.add('no');
  mark.querySelector('b')!.textContent = 'Refused';
  const nobody = data.error_code === 'NOT_ON_WHATSAPP';
  get('none').textContent = nobody ? 'Nobody uses WhatsApp on this number.' : 'Nothing arrived here.';
  phone.dataset.face = 'none';
  say(nobody ? why : 'WhatsApp will not let this number start new chats now, so Wigwag holds them back.', true, nobody ? undefined : line(last!.to));
}

/** After a reload, or back from another page: the same message, where it is now. */
async function restore() {
  let kept: Last;
  try {
    kept = JSON.parse(sessionStorage.getItem(LAST) ?? '');
  } catch {
    return;
  }
  const { call, has } = line(kept.to);
  if (!has()) return sessionStorage.removeItem(LAST);
  stop.abort();
  stop = new AbortController();
  form.querySelector<HTMLInputElement>(`input[value="${kept.to}"]`)!.checked = true;
  text.value = get('note').textContent = kept.words;
  form.dispatchEvent(new Event('input'));
  const { signal } = stop;
  const found = await call('GET', `/v1/devices/{device}/messages/${kept.id}`);
  if (signal.aborted) return;
  clear();
  if (found.status >= 300) return;
  last = kept;
  sessionStorage.setItem(LAST, JSON.stringify(kept));
  show(found.body);
  listen(() => kept, [], () => {}, kept.to);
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
  const guest = await line(chosen().value).sandbox();
  copy(curl('POST', path.replace('{device}', guest.device), body()).replace('$KEY', guest.key), get('copy'));
};
get('clock').textContent = new Date().toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' });
// The sandbox is made at the first sign of interest, so that Send answers at once.
for (const sign of ['pointerenter', 'focusin']) form.addEventListener(sign, () => void shop.sandbox().catch(() => {}), { once: true });
// Without this script the form would only reload the page.
button.disabled = false;
delete button.dataset.loading;
restore().catch(() => {});
addEventListener('pageshow', (e) => e.persisted && restore().catch(() => {}));

/** The dashboard of this visitor's own number. The gateway trades the key for a cookie. */
const door = document.getElementById('dashboard') as HTMLButtonElement;
door.onclick = async () => {
  const told = document.getElementById('dashboard-said')!;
  door.disabled = true;
  try {
    const { key, device } = await shop.sandbox();
    const enter = { method: 'POST', headers: { 'content-type': 'application/json', 'x-wigwag': '1' }, body: JSON.stringify({ key }) };
    const answer = await fetch('/v1/session', enter);
    if (!answer.ok) throw new Error(reason(await answer.json().catch(() => undefined)) ?? 'The sandbox does not answer. Try again in a minute.');
    location.href = `/dashboard/n/${device}/inbox${last && !last.to.endsWith('463') ? `/${last.to}@s.whatsapp.net` : ''}`;
  } catch (e) {
    told.textContent = (e as Error).message;
  }
  door.disabled = false;
};
