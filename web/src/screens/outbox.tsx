// What this number still has to send, what waits for a yes, and what did not arrive.
import { createEffect, createMemo, createSignal, For, Show } from 'solid-js';
import { ask } from '../api';
import { failures, look } from '../failures';
import { back, go, href, parts } from '../route';
import { id, may } from '../state';
import type { Message, Waiting } from '../types';
import { Inside, Line } from '../ui/content';
import { Act, Empty, Head, Mast, tell } from '../ui/parts';
import { Listing, reading } from '../ui/reading';
import { count, inText, kind, many, moment, phone } from '../words';
import { StoryPanel } from './story';

const VIEWS = [
  ['failed', 'Failed'],
  ['queued', 'Waiting'],
  ['accepted', 'Not delivered yet'],
  ['delivered', 'Not read yet'],
  ['read', 'Read'],
] as const;
const NOTHING: Record<string, [string, string]> = {
  failed: ['Nothing failed', 'A message that could not be sent stands here with the reason and what you can do.'],
  queued: ['Nothing is waiting', 'Messages planned for later, and messages written while the number has no connection, wait here.'],
  accepted: ['Everything was delivered', 'Here stands what WhatsApp has and the phone of the other person does not yet.'],
  delivered: ['Nothing here', 'Here stands what arrived and was not opened yet.'],
  read: ['Nothing was read yet', 'Messages that were opened stand here.'],
};

export const Outbox = () => {
  // The address says which messages, so that it can be kept and sent to somebody.
  const named = createMemo(() => VIEWS.find(([name]) => name === parts()[3])?.[0]);
  const view = createMemo(() => named() ?? 'failed');
  const chosen = () => parts()[named() ? 4 : 3];
  const [names, setNames] = createSignal<Record<string, string>>({});
  const list = reading<Message>(
    async () => {
      const found = await ask('GET /devices/{device}/messages', { device: id(), state: view(), limit: 100 });
      setNames(found.names);
      return found.messages;
    },
    () => [id(), view()],
    (e) => e.device === id() && e.event.startsWith('message'),
  );
  const asks = reading<Waiting & { id: string }>(
    async () =>
      may('admin')
        ? (await ask('GET /approvals', {}, { quiet: true }))
            .filter((w) => w.message.device_id === id())
            .map((w) => ({ ...w, id: w.message.id }))
        : [],
    id,
    (e) => e.event.startsWith('message'),
  );
  const decide = (m: Message, word: 'approve' | 'refuse') => async () => {
    if (word === 'approve') await ask('POST /devices/{device}/messages/{id}/approve', { device: m.device_id, id: m.id });
    else await ask('POST /devices/{device}/messages/{id}/refuse', { device: m.device_id, id: m.id });
    await asks.read();
    tell(word === 'approve' ? 'On its way.' : 'Refused. It will not be sent.');
  };
  createEffect(() => view() === 'failed' && list.state() === 'here' && failures().fresh && look());
  return (
    <div class="beside">
      <div class="page">
        <Head title="Outbox" about="Every message this number sends has a state. Open one to see each step and what to do." />
        <Show when={asks.all.length}>
          <section class="asks">
            <h2>{many(asks.all.length, 'message waits', 'messages wait')} for your yes</h2>
            <ul>
              <For each={asks.all}>
                {(w) => (
                  <li>
                    <div>
                      <p class="quiet small">
                        Key <b>{w.key}</b> wants to send this to <b class="num">{phone(w.message.chat)}</b>
                      </p>
                      <div class="bubble">
                        <Inside message={w.message} />
                      </div>
                    </div>
                    <div class="row">
                      <Act class="go" icon="check" run={decide(w.message, 'approve')}>
                        Send it
                      </Act>
                      <Act icon="x" run={decide(w.message, 'refuse')}>
                        Refuse
                      </Act>
                    </div>
                  </li>
                )}
              </For>
            </ul>
          </section>
        </Show>
        <div class="views" role="group" aria-label="Which messages">
          <For each={VIEWS}>
            {([name, word]) => (
              <button type="button" aria-pressed={view() === name} onClick={() => go(href('n', id(), 'outbox', name), true)}>
                {word}
                <Show when={name === 'failed' && failures().all}>{(n) => <span class="num quiet"> {count(n())}</span>}</Show>
              </button>
            )}
          </For>
        </div>
        <Listing
          of={list}
          empty={
            <Empty icon="outbox" title={NOTHING[view()][0]}>
              <p>{NOTHING[view()][1]}</p>
            </Empty>
          }
        >
          <ul class="rows">
            <For each={list.all}>
              {(m) => (
                <li>
                  <a class="cells out" href={href('n', id(), 'outbox', view(), m.id)} aria-current={chosen() === m.id ? 'true' : undefined}>
                    <Mast state={m.state} />
                    <span class="to">
                      <Show when={names()[m.chat]}>
                        {(name) => (
                          <b class="cut" dir="auto">
                            {name()}
                          </b>
                        )}
                      </Show>
                      <span class={names()[m.chat] ? 'num quiet small' : 'num strong'}>{phone(m.chat)}</span>
                    </span>
                    <span class="cut" dir="auto">
                      <Line text={m.text || kind(m.kind)} />
                    </span>
                    <time class="quiet small num">
                      {m.send_at && m.state === 'queued' ? `Goes out ${inText(m.send_at)}` : moment(m.created_at)}
                    </time>
                    <Show when={m.state === 'failed'}>
                      <span class="why small bad">{m.error_code === 'CANCELLED' ? 'Cancelled before it was sent.' : m.error}</span>
                    </Show>
                  </a>
                </li>
              )}
            </For>
          </ul>
        </Listing>
      </div>
      <Show when={chosen()} keyed>
        {(it) => (
          <StoryPanel
            id={it}
            state={list.all.find((m) => m.id === it)?.state}
            name={names()[list.all.find((m) => m.id === it)?.chat ?? '']}
            onClose={() => back(href('n', id(), 'outbox', view()))}
            changed={() => void list.read()}
          />
        )}
      </Show>
    </div>
  );
};
