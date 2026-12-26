// No library: 40 lines of signals and elements.
import { type Chat, chats, clock, type Message, thread } from './data';

type Fn = () => void;
let now: Fn | null = null;
const cell = <T>(v: T) => { const uses = new Set<Fn>(); return { get: () => { if (now) uses.add(now); return v; }, set: (next: T) => { if (next !== v) { v = next; for (const f of [...uses]) f(); } }, off: (f: Fn) => uses.delete(f) }; };
const watch = (f: Fn) => { const run = () => { const before = now; now = run; f(); now = before; }; run(); return run; };
type Kid = string | Node | (() => string) | false;
const el = (tag: string, cls: string | (() => string), ...kids: Kid[]) => {
  const e = document.createElement(tag);
  if (typeof cls === 'string') { if (cls) e.className = cls; } else watch(() => { e.className = cls(); });
  for (const k of kids) if (typeof k === 'function') { const t = document.createTextNode(''); watch(() => { t.data = k(); }); e.append(t); } else if (k !== false) e.append(k);
  return e;
};
const list = <T>(into: Element, items: () => T[], key: (t: T) => string, make: (t: T) => Element) => {
  let old = new Map<string, Element>();
  watch(() => {
    const next = new Map<string, Element>();
    for (const i of items()) { const k = key(i); next.set(k, old.get(k) ?? make(i)); }
    for (const [k, e] of old) if (!next.has(k)) e.remove();
    let at = into.firstElementChild;
    for (const e of next.values()) if (e === at) at = at.nextElementSibling; else into.insertBefore(e, at);
    old = next;
  });
};
type Live = Message & { live: ReturnType<typeof cell<string>> };
const live = (m: Message): Live => ({ ...m, live: cell(m.state) });
const all = chats(), at = cell('c0'), find = cell(''), messages = cell(thread('c0').map(live));
let known = new Map(messages.get().map((m) => [m.id, m]));
const open = (id: string) => { at.set(id); const next = thread(id).map(live); known = new Map(next.map((m) => [m.id, m])); messages.set(next); };
const input = document.createElement('input'), rows = document.createElement('ul'), bubbles = document.createElement('ol');
input.oninput = () => find.set(input.value);
list<Chat>(rows, () => all.filter((c) => c.name.includes(find.get())), (c) => c.id, (c) => { const e = el('li', () => (at.get() === c.id ? 'row on' : 'row'), el('b', '', c.name), el('time', '', clock(c.at)), el('p', '', c.last), c.unread > 0 && el('i', '', String(c.unread))); (e as HTMLElement).onclick = () => open(c.id); return e; });
list<Live>(bubbles, messages.get, (m) => m.id, (m) => el('li', m.mine ? 'mine' : 'theirs', el('p', '', m.text), el('time', '', clock(m.at)), m.mine && el('span', m.live.get, m.live.get)));
document.getElementById('app')!.append(el('main', '', el('nav', '', input, rows), bubbles));
window.run = { open, state: (id, s) => known.get(id)!.live.set(s), add: (m) => { const l = live(m); known.set(m.id, l); messages.set([...messages.get(), l]); }, type: (t) => find.set(t) };
window.ready = true;
