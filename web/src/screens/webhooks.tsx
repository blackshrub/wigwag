// Where the gateway tells your programs what happened, and how that went each time.
import { createMemo, createSignal, For, Show } from 'solid-js';
import { ask, miss } from '../api';
import { go, href, parts } from '../route';
import { devices } from '../state';
import type { Delivery, Webhook } from '../types';
import { Icon } from '../ui/icons';
import { Act, copy, Empty, Field, Head, Menu, Note, Sheet, sure, Tick, tell, wrong } from '../ui/parts';
import { Listing, reading } from '../ui/reading';
import { inText, many, moment } from '../words';
import { ANSWER, about } from './deliveries';

const GROUPS: [string, string, string][] = [
  ['message', 'New messages', 'Somebody writes to you, or you write from the phone.'],
  ['message.*', 'What happens to a message', 'Sent, delivered, read, failed, changed, deleted, a reaction.'],
  ['device.*', 'The state of a number', 'Connected, disconnected, logged out, restricted.'],
  ['group.*', 'Groups', 'Somebody joins or leaves, the name changes.'],
  ['chat.*', 'Chats', 'Archived, pinned, muted, read or deleted, here or on the phone.'],
  ['call.*', 'Calls', 'It rings, somebody answers, it ends.'],
  ['blast.*', 'Blasts', 'Paused or done.'],
  ['contact.*', 'Contacts', 'A new number, photo or about text, and who asks for no more news.'],
];
const host = (url: string | undefined) => {
  try {
    return new URL(url ?? '').host;
  } catch {
    return url ?? '';
  }
};

const path = (url: string | undefined) => {
  try {
    const { pathname } = new URL(url ?? '');
    return pathname === '/' ? '' : pathname;
  } catch {
    return '';
  }
};

const HookSheet = (p: { of?: Webhook; onClose: () => void; done: (w: Webhook) => void }) => {
  const w = p.of;
  const [all, setAll] = createSignal(!w?.events?.length);
  const [events, setEvents] = createSignal(w?.events ?? ['message', 'message.*']);
  const [groups, setGroups] = createSignal(!w?.skip_groups);
  const [people, setPeople] = createSignal(!w?.skip_direct);
  const [channels, setChannels] = createSignal(!w?.skip_channels);
  const [statuses, setStatuses] = createSignal(!w?.skip_statuses);
  const [own, setOwn] = createSignal(!w?.skip_own);
  let form!: HTMLDivElement;
  const value = (name: string) => form.querySelector<HTMLInputElement>(`[name=${name}]`)?.value.trim() ?? '';
  const list = (name: string) =>
    value(name)
      .split(/[\s,]+/)
      .filter(Boolean);
  const save = async () => {
    if (!/^https?:\/\/\S+$/.test(value('url'))) throw miss('url', 'Write the whole address, with https:// at the front.');
    const wish = {
      url: value('url'),
      events: all() ? [] : [...new Set([...events().filter((e) => GROUPS.some(([g]) => g === e)), ...(all() ? [] : list('others'))])],
      skip_groups: !groups(),
      skip_direct: !people(),
      skip_channels: !channels(),
      skip_statuses: !statuses(),
      skip_own: !own(),
      kinds: list('kinds'),
      embed_files_mb: Number(value('files')),
      ...(value('secret') ? { secret: value('secret') } : {}),
    };
    const kept = w
      ? await ask('PATCH /webhooks/{id}', { id: w.id, ...wish })
      : await ask('POST /webhooks', { ...wish, device: value('device') || undefined });
    p.onClose();
    p.done(kept);
  };
  return (
    <Sheet
      title={w ? 'Change the webhook' : 'New webhook'}
      onClose={p.onClose}
      foot={
        <Act class="go" run={save}>
          Save
        </Act>
      }
    >
      <div class="form" ref={form}>
        <Field label="Address" hint="Your program answers here with 200. If it does not, the gateway tries again for a day.">
          <input class="in" name="url" type="url" value={w?.url ?? ''} placeholder="https://example.com/whatsapp" />
        </Field>
        <Show when={!w && devices.length > 1}>
          <Field label="Number">
            <select class="in" name="device">
              <option value="">All numbers, also those that come later</option>
              <For each={devices}>{(d) => <option value={d.id}>{d.name ?? d.id}</option>}</For>
            </select>
          </Field>
        </Show>
        <Tick
          on={all()}
          set={setAll}
          label="Tell it everything"
          hint="Except the messages your programs send, so that a bot never answers itself."
        />
        <Show when={!all()}>
          <div class="ticks">
            <For each={GROUPS}>
              {([name, word, hint]) => (
                <Tick
                  on={events().includes(name)}
                  set={(on) => setEvents(on ? [...events(), name] : events().filter((e) => e !== name))}
                  label={word}
                  hint={hint}
                />
              )}
            </For>
          </div>
          <Field
            label="Other events"
            hint={
              <>
                By name, such as <code>presence.update</code>.
              </>
            }
          >
            <input class="in mono" name="others" value={(w?.events ?? []).filter((e) => !GROUPS.some(([g]) => g === e)).join(', ')} />
          </Field>
        </Show>
        <div class="ticks">
          <Tick on={people()} set={setPeople} label="From chats with one person" />
          <Tick on={groups()} set={setGroups} label="From groups" />
          <Tick on={channels()} set={setChannels} label="From channels" />
          <Tick on={statuses()} set={setStatuses} label="Statuses of contacts" />
          <Tick on={own()} set={setOwn} label="What this number writes itself" />
        </div>
        <Field label="Only these kinds of message" hint="Such as text, image or poll. Empty means every kind.">
          <input class="in mono" name="kinds" value={(w?.kinds ?? []).join(', ')} />
        </Field>
        <Field label="Files" hint="A larger file comes with its address only.">
          <select class="in" name="files">
            <For each={[...new Set([0, 5, 20, 50, w?.embed_files_mb ?? 0])].sort((a, b) => a - b)}>
              {(mb) => (
                <option value={mb} selected={mb === (w?.embed_files_mb ?? 0)}>
                  {mb ? `Inside the event, up to ${mb} MB` : 'Only the address to fetch them'}
                </option>
              )}
            </For>
          </select>
        </Field>
        <Field
          label="Secret"
          hint={
            w?.has_secret
              ? 'It has one. Write a new one to change it.'
              : 'Signs each request, so your program knows that it comes from here. You choose it.'
          }
        >
          <input class="in mono" name="secret" autocomplete="off" />
        </Field>
      </div>
    </Sheet>
  );
};

const Answer = (p: { state: string; status?: number | null }) => (
  <span class={`tag ${ANSWER[p.state]?.[1] ?? ''}`}>
    {ANSWER[p.state]?.[0] ?? p.state}
    {p.status ? `, ${p.status}` : ''}
  </span>
);
const VIEWS = [
  ['all', 'All'],
  ['failed', 'Failed'],
  ['waiting', 'Tries again'],
  ['delivered', 'Got it'],
] as const;
const One = (p: { hook: Webhook; changed: () => void; edit: () => void }) => {
  // webhooks/<id>/<which>/<one of them>
  const view = createMemo(() => VIEWS.find(([name]) => name === parts()[2])?.[0] ?? 'all');
  const open = createMemo(() => Number(parts()[3]) || undefined);
  const show = (which: string, one?: number) => go(href('webhooks', p.hook.id, which, one ? String(one) : undefined), true);
  const id = createMemo(() => p.hook.id);
  let found = false;
  const list = reading<Delivery>(
    async () => {
      const wish = { id: id(), state: view() === 'all' ? undefined : view() };
      const newest = await ask('GET /webhooks/{id}/deliveries', { ...wish, limit: 100 }, { quiet: true });
      const one = open();
      if (!one || newest.some((d) => d.id === one)) return newest;
      // A link to one that is older than this page.
      const older = await ask('GET /webhooks/{id}/deliveries', { ...wish, before: one + 1, limit: 1 }, { quiet: true });
      return [...newest, ...older.filter((d) => d.id === one)];
    },
    () => [id(), view()],
    () => true,
  );
  const test = async () => {
    const said = await ask('POST /webhooks/{id}/test', { id: p.hook.id });
    if (said.ok) tell(`It answered with ${said.status} in ${said.took_ms} ms.`);
    else if (!said.delivery) tell(said.error ?? `It answered with ${said.status}.`, { bad: true });
    if (said.delivery) show('all', said.delivery);
    await list.read();
  };
  const since = async () => {
    const day = Math.floor(Date.now() / 1000) - 86_400;
    if (
      !(await sure(
        'Send the events of the last 24 hours again?',
        'Your program gets them a second time, with the same ids. Use it after a fault on your side.',
        'Send again',
        false,
      ))
    )
      return;
    const { count } = await ask('POST /webhooks/{id}/resend', { id: p.hook.id, since: day });
    tell(count ? `${many(count, 'event')} on the way again.` : 'There were no events in the last 24 hours.');
  };
  const drop = async () => {
    if (!(await sure('Delete this webhook?', `${host(p.hook.url)} hears nothing more from this gateway.`, 'Delete'))) return;
    await ask('DELETE /webhooks/{id}', { id: p.hook.id });
    p.changed();
    go(href('webhooks'), true);
  };
  return (
    <div class="page">
      <div>
        <a class="small" href={href('webhooks')}>
          All webhooks
        </a>
      </div>
      <Head title={`${host(p.hook.url)}${path(p.hook.url)}`} about={<span class="mono cut">{p.hook.url}</span>}>
        <Act class="go" icon="send" run={test}>
          Send a test
        </Act>
        <button type="button" class="btn" onClick={p.edit}>
          <Icon name="edit" size={18} />
          Change
        </button>
        <Menu label="More for this webhook" button={() => <Icon name="more" />}>
          <button type="button" onClick={since}>
            <Icon name="again" size={18} />
            Send events again
          </button>
          <button
            type="button"
            onClick={async () => {
              await ask('PATCH /webhooks/{id}', { id: p.hook.id, paused: !p.hook.paused });
              p.changed();
            }}
          >
            <Icon name={p.hook.paused ? 'play' : 'pause'} size={18} />
            {p.hook.paused ? 'Go on' : 'Pause'}
          </button>
          <button type="button" class="no" onClick={drop}>
            <Icon name="trash" size={18} />
            Delete
          </button>
        </Menu>
      </Head>
      <Show when={p.hook.paused}>
        <Note kind="ask">Paused. New events are not sent to it until you let it go on.</Note>
      </Show>
      <div class="views" role="group" aria-label="Which events">
        <For each={VIEWS}>
          {([name, word]) => (
            <button type="button" aria-pressed={view() === name} onClick={() => show(name)}>
              {word}
            </button>
          )}
        </For>
      </div>
      <Listing
        of={list}
        high={44}
        empty={
          <Empty icon="hook" title={view() === 'all' ? 'Nothing was sent yet' : 'None of these'}>
            <p>{view() === 'all' ? 'Send a test, or wait for the next message.' : 'No event is in this state.'}</p>
          </Empty>
        }
      >
        <ul class="rows">
          <For each={list.all}>
            {(d) => (
              <li
                ref={(row) => open() === d.id && !found && ((found = true), queueMicrotask(() => row.scrollIntoView({ block: 'nearest' })))}
              >
                <button
                  type="button"
                  class="cells sent"
                  aria-expanded={open() === d.id}
                  onClick={() => show(view(), open() === d.id ? undefined : d.id)}
                >
                  <code>{d.event}</code>
                  <span class="cut about" dir="auto">
                    {about(d)}
                  </span>
                  <Answer state={d.state} status={d.status} />
                  <span class="quiet small num">{d.took_ms ? `${d.took_ms} ms` : ''}</span>
                  <time class="quiet small num">{moment(d.created_at)}</time>
                  <Show when={d.error}>
                    <span class="why small bad">{d.error}</span>
                  </Show>
                </button>
                <Show when={open() === d.id}>
                  <div class="more">
                    <Show when={d.state !== 'delivered' && d.next_at}>
                      <p class="small">
                        Try {d.attempts + 1} goes out {inText(d.next_at!)}.
                      </p>
                    </Show>
                    <pre>{JSON.stringify(d.body, null, 2)}</pre>
                    <div class="row">
                      <Act
                        icon="again"
                        run={async () => {
                          await ask('POST /deliveries/{id}/resend', { id: d.id });
                          tell('On its way again.');
                          await list.read();
                          setTimeout(list.read, 1200);
                        }}
                      >
                        Send this again
                      </Act>
                      <button type="button" class="btn" onClick={() => copy(JSON.stringify(d.body, null, 2))}>
                        <Icon name="copy" size={18} />
                        Copy
                      </button>
                    </div>
                  </div>
                </Show>
              </li>
            )}
          </For>
        </ul>
      </Listing>
    </div>
  );
};

export const Webhooks = () => {
  const [editing, setEditing] = createSignal<Webhook | true>();
  // Read again on the way back to the list, because the last answers have changed.
  const atList = createMemo(() => !parts()[1]);
  const list = reading<Webhook>(() => ask('GET /webhooks', {}, { quiet: true }), atList, atList);
  const chosen = createMemo(() => list.all.find((w) => w.id === parts()[1]));
  return (
    <>
      <Show
        when={chosen()}
        fallback={
          <div class="page">
            <Head
              title="Webhooks"
              about="The gateway calls your program when something happens. Each call is kept with its answer, so you can look and send it again."
            >
              <button type="button" class="btn go" onClick={() => setEditing(true)}>
                <Icon name="plus" size={18} />
                New webhook
              </button>
            </Head>
            <Listing
              of={list}
              empty={
                <Empty icon="hook" title="No program is told anything yet">
                  <p>Add the address of your program. You can send a test at once and see what it answers.</p>
                </Empty>
              }
            >
              <ul class="rows">
                <For each={list.all}>
                  {(w) => (
                    <li>
                      <a class="cells hook" href={href('webhooks', w.id)}>
                        <b class="cut">
                          {host(w.url)}
                          <span class="path">{path(w.url)}</span>
                        </b>
                        <Show when={!w.paused} fallback={<span class="tag ask">Paused</span>}>
                          <Show when={w.last} fallback={<span class="tag">Nothing sent yet</span>}>
                            {(last) => <Answer state={last().state} status={last().status} />}
                          </Show>
                        </Show>
                        <span class="quiet small cut">
                          {w.device ? `Only ${w.device}` : 'All numbers'},{' '}
                          {w.events?.length
                            ? w.events.map((e) => GROUPS.find(([g]) => g === e)?.[1].toLowerCase() ?? e).join(', ')
                            : 'every event'}
                        </span>
                        <time class="quiet small num">{w.last ? moment(w.last.at) : ''}</time>
                        <Show when={w.last?.state !== 'delivered' && w.last?.error}>
                          {(why) => <span class="why small bad">{why()}</span>}
                        </Show>
                      </a>
                    </li>
                  )}
                </For>
              </ul>
            </Listing>
          </div>
        }
      >
        {(w) => <One hook={w()} changed={() => void list.read()} edit={() => setEditing(w())} />}
      </Show>
      <Show when={editing()} keyed>
        {(w) => (
          <HookSheet
            of={w === true ? undefined : w}
            onClose={() => setEditing()}
            done={(kept) => list.read().then(() => (tell('Saved.'), go(href('webhooks', kept.id))), wrong)}
          />
        )}
      </Show>
    </>
  );
};
