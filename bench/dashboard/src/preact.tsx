import { signal, type Signal } from '@preact/signals';
import { render } from 'preact';
import { type Chat, chats, clock, type Message, thread } from './data';

type Live = Omit<Message, 'state'> & { state: Signal<string> };
const live = (m: Message): Live => ({ ...m, state: signal(m.state) });
const all = signal(chats()), at = signal('c0'), messages = signal(thread('c0').map(live)), find = signal('');
const byId = () => new Map(messages.peek().map((m) => [m.id, m]));
let known = byId();
const open = (id: string) => { at.value = id; messages.value = thread(id).map(live); known = byId(); };
const Row = ({ c }: { c: Chat }) => (
  <li class={at.value === c.id ? 'row on' : 'row'} onClick={() => open(c.id)}><b>{c.name}</b><time>{clock(c.at)}</time><p>{c.last}</p>{c.unread > 0 && <i>{c.unread}</i>}</li>
);
const Bubble = ({ m }: { m: Live }) => <li class={m.mine ? 'mine' : 'theirs'}><p>{m.text}</p><time>{clock(m.at)}</time>{m.mine && <span class={m.state.value}>{m.state}</span>}</li>;
const App = () => (
  <main><nav><input value={find} onInput={(e) => { find.value = e.currentTarget.value; }} /><ul>{all.value.filter((c) => c.name.includes(find.value)).map((c) => <Row key={c.id} c={c} />)}</ul></nav>
    <ol>{messages.value.map((m) => <Bubble key={m.id} m={m} />)}</ol></main>
);
render(<App />, document.getElementById('app')!);
window.run = { open, state: (id, s) => { known.get(id)!.state.value = s; }, add: (m) => { const l = live(m); known.set(m.id, l); messages.value = [...messages.value, l]; }, type: (t) => { find.value = t; } };
window.ready = true;
