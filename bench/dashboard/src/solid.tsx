import { createMemo, createSelector, createSignal, For, Show, type Accessor, type Setter } from 'solid-js';
import { render } from 'solid-js/web';
import { type Chat, chats, clock, type Message, thread } from './data';

type Live = Message & { live: Accessor<string>; set: Setter<string> };
const live = (m: Message): Live => { const [live, set] = createSignal(m.state); return { ...m, live, set }; };
const all = chats();
const [at, setAt] = createSignal('c0'), [find, setFind] = createSignal(''), [messages, setMessages] = createSignal(thread('c0').map(live));
let known = new Map(messages().map((m) => [m.id, m]));
const open = (id: string) => { setAt(id); const next = thread(id).map(live); known = new Map(next.map((m) => [m.id, m])); setMessages(next); };
const App = () => {
  const shown = createMemo<Chat[]>(() => all.filter((c) => c.name.includes(find())));
  const here = createSelector(at);
  return (
    <main><nav><input value={find()} onInput={(e) => setFind(e.currentTarget.value)} /><ul><For each={shown()}>{(c) => <li class={here(c.id) ? 'row on' : 'row'} onClick={() => open(c.id)}><b>{c.name}</b><time>{clock(c.at)}</time><p>{c.last}</p><Show when={c.unread > 0}><i>{c.unread}</i></Show></li>}</For></ul></nav>
      <ol><For each={messages()}>{(m) => <li class={m.mine ? 'mine' : 'theirs'}><p>{m.text}</p><time>{clock(m.at)}</time><Show when={m.mine}><span class={m.live()}>{m.live()}</span></Show></li>}</For></ol></main>
  );
};
render(() => <App />, document.getElementById('app')!);
window.run = { open, state: (id, s) => { known.get(id)!.set(s); }, add: (m) => { const l = live(m); known.set(m.id, l); setMessages((x) => [...x, l]); }, type: (t) => { setFind(t); } };
window.ready = true;
