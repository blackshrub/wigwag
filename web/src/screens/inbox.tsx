// Chats on the left, the open one beside it. On a phone one of the two is on the screen.
import { createEffect, createMemo, createSignal, For, on, onCleanup, Show } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import { ask } from '../api';
import { draft } from '../drafts';
import { listen, onReturn, soon } from '../live';
import { go, href, parts } from '../route';
import { id, may } from '../state';
import type { Chat, Message } from '../types';
import { Line } from '../ui/content';
import { Icon } from '../ui/icons';
import { Empty, Face, Mast, Waiting, wrong } from '../ui/parts';
import { isGroup, kind, titleOf, when } from '../words';
import { NewMessage } from './new';
import { Thread } from './thread';

const PAGE = 50;
type View = 'all' | 'unread' | 'archived';
const VIEWS: [View, string][] = [
  ['all', 'All'],
  ['unread', 'Unread'],
  ['archived', 'Archived'],
];

export const Inbox = () => {
  const [chats, setChats] = createStore<Chat[]>([]);
  const [total, setTotal] = createSignal<number>();
  const [view, setView] = createSignal<View>('all');
  const [query, setQuery] = createSignal('');
  const [words, setWords] = createSignal<Message[]>([]);
  const [names, setNames] = createSignal<Record<string, string>>({});
  const [pages, setPages] = createSignal(1);
  const [making, setMaking] = createSignal(false);
  let search!: HTMLInputElement;
  const open = createMemo(() => parts()[3]);
  let turn = 0;

  const read = async () => {
    const mine = ++turn;
    const device = id();
    if (!device) return;
    const wanted = {
      device,
      limit: PAGE * pages(),
      query: query() || undefined,
      unread: view() === 'unread' || undefined,
      archived: view() === 'archived' ? true : query() ? undefined : false,
    };
    const [found, inside] = await Promise.all([
      ask('GET /devices/{device}/chats', wanted, { quiet: turn > 1 && !query() }),
      query().length > 1
        ? ask('GET /devices/{device}/messages/search', { device, query: query(), limit: 20 }).catch(() => ({ messages: [], names: {} }))
        : { messages: [] as Message[], names: {} },
    ]);
    // A slower answer to an older question must not replace a newer one.
    if (mine !== turn) return;
    setChats(reconcile(found.chats, { key: 'id' }));
    setWords(inside.messages);
    setNames(inside.names);
    setTotal(found.total);
  };
  createEffect(on(id, () => (setChats([]), setTotal(undefined), setPages(1)), { defer: true }));
  createEffect(on([id, view, pages], () => void read().catch(wrong)));
  let typed: ReturnType<typeof setTimeout> | undefined;
  createEffect(on(query, () => (clearTimeout(typed), (typed = setTimeout(() => read().catch(wrong), 160))), { defer: true }));
  const refresh = soon(read);
  onCleanup(listen((e) => e.device === id() && e.event.startsWith('message') && refresh()));
  onCleanup(onReturn(refresh));

  const keys = (e: KeyboardEvent) => {
    const field = (e.target as Element).closest('input, textarea, select, dialog, [popover]');
    if (field || e.metaKey || e.ctrlKey || e.altKey) return;
    const at = chats.findIndex((c) => c.id === open());
    if (e.key === '/') search.focus();
    else if (e.key === 'n' && may('send')) setMaking(true);
    else if ((e.key === 'j' || e.key === 'k') && chats.length)
      go(href('n', id(), 'inbox', chats[Math.max(0, Math.min(chats.length - 1, at + (e.key === 'j' ? 1 : -1)))].id), true);
    else return;
    e.preventDefault();
  };
  document.addEventListener('keydown', keys);
  onCleanup(() => document.removeEventListener('keydown', keys));

  let end!: HTMLDivElement;
  const watch = new IntersectionObserver(
    ([e]) => e.isIntersecting && chats.length < (total() ?? 0) && chats.length >= PAGE * pages() && setPages(pages() + 1),
    { rootMargin: '400px' },
  );
  createEffect(() => (total(), end && (watch.unobserve(end), watch.observe(end))));
  onCleanup(() => watch.disconnect());

  const chosen = () => chats.find((c) => c.id === open());
  return (
    <div class="inbox" data-open={open() ? '' : undefined}>
      <section class="list" aria-label="Chats">
        <header>
          <h1>Inbox</h1>
          <Show when={may('send')}>
            <button type="button" class="btn go" onClick={() => setMaking(true)} title="New message (N)">
              <Icon name="plus" size={18} />
              New
            </button>
          </Show>
          <label class="find">
            <Icon name="search" size={18} />
            <input
              ref={search}
              type="search"
              placeholder="Search chats and messages"
              aria-label="Search chats and messages"
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value.trim())}
              onKeyDown={(e) => e.key === 'Escape' && ((e.currentTarget.value = ''), setQuery(''), e.currentTarget.blur())}
            />
          </label>
          <div class="views" role="group" aria-label="Which chats">
            <For each={VIEWS}>
              {([name, word]) => (
                <button type="button" aria-pressed={view() === name} onClick={() => (setPages(1), setView(name))}>
                  {word}
                </button>
              )}
            </For>
          </div>
        </header>
        <Show when={total() !== undefined} fallback={<Waiting rows={8} high={64} />}>
          <ul class="chats">
            <Show when={!query() && view() === 'all' && !chats.some((c) => c.id === open()) && open()}>
              {(chat) => (
                <li>
                  <a href={href('n', id(), 'inbox', chat())} aria-current="true">
                    <Face id={chat()} name={chosen()?.name} group={isGroup(chat())} />
                    <b class="cut" dir="auto">
                      {titleOf({ id: chat(), name: chosen()?.name })}
                    </b>
                    <time />
                    <span class="cut quiet">Open now</span>
                  </a>
                </li>
              )}
            </Show>
            <For each={chats}>
              {(c) => (
                <li>
                  <a
                    href={href('n', id(), 'inbox', c.id)}
                    aria-current={c.id === open() ? 'true' : undefined}
                    classList={{ unread: c.unread > 0 }}
                  >
                    <Face id={c.id} name={c.name} group={isGroup(c.id)} />
                    <b class="cut" dir="auto">
                      {titleOf(c)}
                    </b>
                    <time class="num">{c.last_at ? when(c.last_at) : ''}</time>
                    <span class="cut quiet" dir="auto">
                      <Show
                        when={c.id !== open() && draft(id(), c.id)}
                        fallback={
                          <>
                            <Show when={c.last_state}>{(state) => <Mast state={state()} />}</Show>
                            {c.last_from_me ? 'You: ' : ''}
                            <Line text={c.last_text || kind(c.last_kind) || 'No messages yet'} />
                          </>
                        }
                      >
                        {(text) => (
                          <>
                            <b class="began">Draft:</b> {text()}
                          </>
                        )}
                      </Show>
                    </span>
                    <span class="marks">
                      <Show when={c.pinned}>
                        <Icon name="pin" size={16} />
                      </Show>
                      <Show when={c.muted_until}>
                        <Icon name="mute" size={16} />
                      </Show>
                      <Show when={c.unread}>
                        <span class="badge">
                          {c.unread > 99 ? '99+' : c.unread}
                          <span class="hidden"> unread</span>
                        </span>
                      </Show>
                    </span>
                  </a>
                </li>
              )}
            </For>
          </ul>
          <Show when={words().length}>
            <h2 class="part">Messages with “{query()}”</h2>
            <ul class="chats">
              <For each={words()}>
                {(m) => (
                  <li>
                    <a href={href('n', id(), 'inbox', m.chat, m.id)}>
                      <Face id={m.chat} name={names()[m.chat]} group={isGroup(m.chat)} />
                      <b class="cut" dir="auto">
                        {titleOf({ id: m.chat, name: names()[m.chat] })}
                      </b>
                      <time class="num">{when(m.created_at)}</time>
                      <span class="cut quiet" dir="auto">
                        <Line text={m.text ?? ''} />
                      </span>
                    </a>
                  </li>
                )}
              </For>
            </ul>
          </Show>
          <Show when={!chats.length && !words().length}>
            <Show
              when={query()}
              fallback={
                <Empty icon="inbox" title={view() === 'all' ? 'No chats yet' : view() === 'unread' ? 'Nothing unread' : 'Nothing archived'}>
                  <Show
                    when={view() === 'all'}
                    fallback={
                      <p>
                        {view() === 'unread'
                          ? 'You have answered or read everything.'
                          : 'A chat you archive moves here until somebody writes again.'}
                      </p>
                    }
                  >
                    <p>A chat appears here when somebody writes to this number, or when you write first.</p>
                  </Show>
                </Empty>
              }
            >
              <Empty icon="search" title="Nothing found">
                <p>No chat and no message has “{query()}” in it.</p>
              </Empty>
            </Show>
          </Show>
          <div ref={end} />
        </Show>
      </section>
      <Show
        when={open()}
        keyed
        fallback={
          <section class="nothing">
            <Empty icon="reply" title="Choose a chat">
              <p>
                Or press <kbd>N</kbd> to write to somebody, <kbd>/</kbd> to search, <kbd>J</kbd> and <kbd>K</kbd> to go through the list.
              </p>
            </Empty>
          </section>
        }
      >
        {(chat) => <Thread chat={chat} known={chosen()} focus={parts()[4]} changed={refresh} />}
      </Show>
      <Show when={making()}>
        <NewMessage onClose={() => setMaking(false)} />
      </Show>
    </div>
  );
};
