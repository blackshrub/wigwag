// One chat: what was said, and the field to answer in.
import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import { ask, upload } from '../api';
import { draft, keep } from '../drafts';
import { listen, onReturn, soon } from '../live';
import { back, go, href } from '../route';
import { id, may, device as number } from '../state';
import type { Chat, Message } from '../types';
import { Inside, Line } from '../ui/content';
import { Icon } from '../ui/icons';
import { copy, Empty, Face, Mast, Menu, sure, tell, Waiting, wrong } from '../ui/parts';
import { clock, dayInText, dayOf, isGroup, kind, phone, titleOf } from '../words';
import { type Extra, ExtraSheet } from './extras';
import { Person } from './person';
import { StoryPanel } from './story';

const PAGE = 50;
const FACES = ['👍', '❤️', '😂', '😮', '😢', '🙏'];

export const Thread = (p: { chat: string; known?: Chat; focus?: string; changed: () => void }) => {
  const device = id();
  const [chat, setChat] = createSignal<Chat>();
  const [messages, setMessages] = createStore<Message[]>([]);
  const [ready, setReady] = createSignal(false);
  const [before, setBefore] = createSignal<number | null>();
  const [sending, setSending] = createSignal<{ key: string; text: string; at: number }[]>([]);
  const [reply, setReply] = createSignal<Message>();
  const [files, setFiles] = createSignal<File[]>([]);
  const [extra, setExtra] = createSignal<Extra>();
  const [person, setPerson] = createSignal(false);
  const [names, setNames] = createSignal<Record<string, string>>({});
  const [away, setAway] = createSignal(false);
  /** Not there for a key that may only read. */
  let field!: HTMLTextAreaElement;
  let pick!: HTMLInputElement;
  let box!: HTMLDivElement;
  let top!: HTMLDivElement;
  let lines!: HTMLDivElement;
  const about = createMemo(() => p.known ?? chat() ?? ({ id: p.chat } as Chat));

  const merge = (fresh: Message[]) => {
    // Older pages stay, the newest page is taken as the gateway has it now.
    const from = fresh.at(-1);
    const inside = new Set(fresh.map((m) => m.id));
    const older = from ? messages.filter((m) => !inside.has(m.id) && m.created_at <= from.created_at) : [];
    setMessages(reconcile([...older, ...fresh.toReversed()], { key: 'id' }));
  };
  let count = 0;
  const read = async () => {
    const page = await ask('GET /devices/{device}/messages', { device, chat: p.chat, limit: PAGE }, { quiet: count++ > 0 });
    merge(page.messages);
    if (before() === undefined) setBefore(page.next_before ?? null);
    setReady(true);
    setNames((all) => ({ ...all, ...page.names }));
  };
  const older = async () => {
    const at = before();
    if (!at) return;
    setBefore(null);
    const page = await ask('GET /devices/{device}/messages', { device, chat: p.chat, limit: PAGE, before: at }, { quiet: true });
    setMessages(reconcile([...page.messages.toReversed(), ...messages], { key: 'id' }));
    setBefore(page.next_before ?? null);
    setNames((all) => ({ ...all, ...page.names }));
  };
  const seen = () => {
    if (document.hidden || !may('send') || !(p.known?.unread ?? chat()?.unread)) return;
    ask('DELETE /devices/{device}/chats/{chat}/unread', { device, chat: p.chat }, { quiet: true }).then(p.changed, () => {});
  };
  const refresh = soon(read, 120);
  onMount(() => {
    read()
      .catch(wrong)
      .finally(() => setReady(true));
    if (!p.known) ask('GET /devices/{device}/chats/{chat}', { device, chat: p.chat }, { quiet: true }).then(setChat, () => {});
    if (field) field.value = draft(device, p.chat);
    if (matchMedia('(pointer: fine)').matches) field?.focus({ preventScroll: true });
    // A message that is added pushes the others up. They slide there instead of jumping.
    let [high, newest] = [0, ''];
    const grows = new ResizeObserver(() => {
      const [was, before] = [high, newest];
      high = lines.offsetHeight;
      newest = `${messages.at(-1)?.id} ${sending().length}`;
      const by = high - was;
      if (!was || !before || before.startsWith('undefined') || before === newest || by <= 0 || by > 400 || box.scrollTop < -2) return;
      if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
      const move = [{ transform: `translateY(${by}px)` }, { transform: 'none' }];
      lines.animate(move, { duration: 180, easing: 'cubic-bezier(0.2, 0, 0, 1)', composite: 'add' });
    });
    grows.observe(lines);
    onCleanup(() => grows.disconnect());
    const watch = new IntersectionObserver(([e]) => e.isIntersecting && older().catch(wrong), { root: box, rootMargin: '600px' });
    watch.observe(top);
    onCleanup(() => watch.disconnect());
  });
  createEffect(() => p.known?.unread && seen());
  document.addEventListener('visibilitychange', seen);
  onCleanup(() => {
    document.removeEventListener('visibilitychange', seen);
  });
  onCleanup(
    listen((e) => {
      if (e.device !== device || !e.event.startsWith('message')) return;
      const state = e.event === 'message.state' && e.data.state;
      // A step on the way is drawn at once. Anything else is read again.
      if (state && e.ids?.length) for (const one of e.ids) setMessages((m) => m.id === one, 'state', state as string);
      if (state !== 'delivered' && state !== 'read') refresh();
    }),
  );
  onCleanup(onReturn(refresh));

  const write = (text: string) => {
    field.value = text;
    keep(device, p.chat, text);
  };
  const send = async () => {
    const text = field.value.trim();
    const chosen = files();
    const answer = reply()?.id;
    if (!text && !chosen.length) return;
    const key = crypto.randomUUID?.() ?? `${Date.now()}${Math.random()}`;
    field.value = '';
    keep(device, p.chat, '');
    setFiles([]);
    setReply();
    setSending((all) => [
      ...all,
      {
        key,
        at: Math.floor(Date.now() / 1000),
        text: chosen.length ? `${chosen.map((f) => f.name).join(', ')}${text ? `\n${text}` : ''}` : text,
      },
    ]);
    box.scrollTop = 0;
    try {
      // Whoever writes here does it now, so it does not wait for the sending hours.
      const to = { device, to: p.chat, reply_to: answer, any_hour: true };
      if (!chosen.length) await ask('POST /devices/{device}/messages/text', { ...to, text }, { key });
      for (const [n, file] of chosen.entries()) {
        const kept = await upload(file);
        const type = file.type.split('/')[0];
        const caption = n === 0 && text ? text : undefined;
        const one = { key: `${key}-${n}` };
        if (type === 'image' && !file.type.includes('svg'))
          await ask('POST /devices/{device}/messages/image', { ...to, file: kept, caption }, one);
        else if (type === 'video') await ask('POST /devices/{device}/messages/video', { ...to, file: kept, caption }, one);
        else if (type === 'audio') await ask('POST /devices/{device}/messages/audio', { ...to, file: kept }, one);
        else await ask('POST /devices/{device}/messages/document', { ...to, file: kept, caption }, one);
      }
      await read();
      p.changed();
    } catch (e) {
      // Nothing that was written is lost.
      if (!field.value) write(text);
      if (chosen.length) setFiles(chosen);
      wrong(e);
    } finally {
      setSending((all) => all.filter((s) => s.key !== key));
    }
  };
  let told = 0;
  const typing = () => {
    keep(device, p.chat, field.value);
    if (Date.now() - told < 8000 || !field.value.trim()) return;
    told = Date.now();
    ask('POST /devices/{device}/chats/{chat}/typing', { device, chat: p.chat, state: 'typing' }, { quiet: true }).catch(() => {});
  };
  const press = (e: KeyboardEvent) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && matchMedia('(pointer: fine)').matches) {
      e.preventDefault();
      send();
    } else if (e.key === 'Escape') {
      if (reply()) setReply();
      else field.blur();
    }
  };
  const add = (list: FileList | null | undefined) => list?.length && setFiles([...files(), ...list].slice(0, 30));
  const react = (m: Message, emoji: string) => {
    const mine = m.reactions?.some((r) => r.emoji === emoji && r.sender.split(/[:@]/)[0] === ownNumber());
    return (
      mine
        ? ask('DELETE /devices/{device}/messages/{id}/reaction', { device, id: m.id })
        : ask('PUT /devices/{device}/messages/{id}/reaction', { device, id: m.id, emoji })
    ).then(refresh, wrong);
  };
  const ownNumber = () => number()?.jid?.split(/[:@]/)[0];
  const revoke = async (m: Message) => {
    if (
      !(await sure(
        'Delete for everyone?',
        'The message disappears on every phone. WhatsApp shows that something was deleted.',
        'Delete for everyone',
      ))
    )
      return;
    await ask('DELETE /devices/{device}/messages/{id}', { device, id: m.id }).then(refresh, wrong);
  };
  const of = (name: string | null | undefined) => (name ? messages.find((m) => m.id === name) : undefined);
  const story = (m: Message) => go(href('n', device, 'inbox', p.chat, m.id), !!p.focus);
  const close = () => back(href('n', device, 'inbox', p.chat));
  const chatDo = (route: 'archive' | 'pin' | 'mute', on: boolean, said: string) =>
    ask(`${on ? 'POST' : 'DELETE'} /devices/{device}/chats/{chat}/${route}` as 'POST /devices/{device}/chats/{chat}/pin', {
      device,
      chat: p.chat,
    }).then(() => (p.changed(), tell(said)), wrong);

  return (
    <>
      <section
        class="thread"
        aria-label={`Chat with ${titleOf(about())}`}
        onDragOver={(e) => e.preventDefault()}
        onDrop={(e) => (e.preventDefault(), add(e.dataTransfer?.files))}
      >
        <header>
          <button type="button" class="icon only-phone" aria-label="Back to the list" onClick={() => back(href('n', device, 'inbox'))}>
            <Icon name="left" />
          </button>
          <h1>
            <button type="button" class="whom" onClick={() => setPerson(true)}>
              <Face id={p.chat} name={about().name} group={isGroup(p.chat)} />
              <span class="names">
                <b class="cut" dir="auto">
                  {titleOf(about())}
                </b>
                <small class="quiet num">{isGroup(p.chat) ? 'Group' : about().name ? phone(p.chat) : 'Not in your contacts'}</small>
              </span>
            </button>
          </h1>
          <Menu label="More for this chat" button={() => <Icon name="more" />}>
            <button type="button" onClick={() => setPerson(true)}>
              <Icon name="info" />
              About {isGroup(p.chat) ? 'this group' : 'this person'}
            </button>
            <Show when={may('send')}>
              <button type="button" onClick={() => chatDo('pin', !about().pinned, about().pinned ? 'Unpinned.' : 'Pinned.')}>
                <Icon name="pin" />
                {about().pinned ? 'Unpin' : 'Pin to the top'}
              </button>
              <button type="button" onClick={() => chatDo('mute', !about().muted_until, about().muted_until ? 'Sound is back.' : 'Muted.')}>
                <Icon name="mute" />
                {about().muted_until ? 'Unmute' : 'Mute'}
              </button>
              <button
                type="button"
                onClick={() => chatDo('archive', !about().archived, about().archived ? 'Back in the inbox.' : 'Archived.')}
              >
                <Icon name="archive" />
                {about().archived ? 'Take out of the archive' : 'Archive'}
              </button>
              <button
                type="button"
                onClick={() =>
                  ask('POST /devices/{device}/chats/{chat}/unread', { device, chat: p.chat }).then(
                    () => (p.changed(), go(href('n', device, 'inbox'))),
                    wrong,
                  )
                }
              >
                <Icon name="inbox" />
                Mark as unread
              </button>
            </Show>
          </Menu>
        </header>
        <div class="talk" ref={box} onScroll={() => setAway(box.scrollTop < -400)}>
          <div class="lines" ref={lines}>
            <div ref={top} />
            <Show when={ready()} fallback={<Waiting rows={5} />}>
              <Show when={!messages.length && !sending().length}>
                <Empty title="No messages yet">
                  <p>What you write here goes out from this number.</p>
                </Empty>
              </Show>
              <ol>
                <For each={messages}>
                  {(m, n) => {
                    const last = () => messages[n() - 1];
                    const newDay = () => !last() || dayOf(last().created_at) !== dayOf(m.created_at);
                    const follows = () =>
                      !newDay() && last().from_me === m.from_me && last().sender === m.sender && m.created_at - last().created_at < 300;
                    return (
                      <>
                        <Show when={newDay()}>
                          <li class="day">
                            <span>{dayOf(m.created_at)}</span>
                          </li>
                        </Show>
                        <li class="line" classList={{ mine: m.from_me, follows: follows(), chosen: p.focus === m.id }}>
                          <div
                            class="bubble"
                            classList={{ short: m.kind === 'text' && !m.edited_at && !m.deleted_at && m.state !== 'queued' }}
                          >
                            <Show when={isGroup(p.chat) && !m.from_me && !follows()}>
                              <b class="small from">{names()[m.sender ?? ''] ?? phone(m.sender)}</b>
                            </Show>
                            <Show when={m.reply_to}>
                              <blockquote class="cut small">
                                <Line text={of(m.reply_to)?.text || kind(of(m.reply_to)?.kind) || 'An earlier message'} />
                              </blockquote>
                            </Show>
                            <Inside message={m} />
                            <footer class="small num">
                              <Show when={m.edited_at}>
                                <span>edited</span>
                              </Show>
                              <Show when={m.send_at && m.state === 'queued'}>
                                <span>goes out {dayInText(m.send_at!)}</span>
                              </Show>
                              <time>{clock(m.send_at && m.state === 'queued' ? m.send_at : m.created_at)}</time>
                              <Show when={m.from_me}>
                                <button type="button" onClick={() => story(m)} aria-label="What happened to this message">
                                  <Mast state={m.state} />
                                </button>
                              </Show>
                            </footer>
                            <Show when={m.reactions?.length}>
                              <ul class="faces" aria-label="Reactions">
                                <For each={[...new Set(m.reactions?.map((r) => r.emoji))]}>
                                  {(face) => (
                                    <li>
                                      {face}
                                      <Show when={m.reactions!.filter((r) => r.emoji === face).length > 1}>
                                        <span class="num">{m.reactions!.filter((r) => r.emoji === face).length}</span>
                                      </Show>
                                    </li>
                                  )}
                                </For>
                              </ul>
                            </Show>
                          </div>
                          <Show when={may('send') && !m.deleted_at}>
                            <Menu label="More for this message" class="icon act" button={() => <Icon name="more" size={18} />}>
                              <div class="react" role="group" aria-label="React">
                                <For each={FACES}>
                                  {(face) => (
                                    <button type="button" onClick={() => react(m, face)}>
                                      {face}
                                    </button>
                                  )}
                                </For>
                              </div>
                              <button type="button" onClick={() => (setReply(m), field.focus())}>
                                <Icon name="reply" />
                                Reply
                              </button>
                              <Show when={m.text}>
                                <button type="button" onClick={() => copy(m.text ?? '')}>
                                  <Icon name="copy" />
                                  Copy the text
                                </button>
                              </Show>
                              <button type="button" onClick={() => story(m)}>
                                <Icon name="info" />
                                What happened to it
                              </button>
                              <Show when={m.from_me && m.state === 'queued'}>
                                <button
                                  type="button"
                                  class="no"
                                  onClick={() =>
                                    ask('POST /devices/{device}/messages/{id}/cancel', { device, id: m.id }).then(refresh, wrong)
                                  }
                                >
                                  <Icon name="x" />
                                  Do not send
                                </button>
                              </Show>
                              <Show when={m.from_me && ['accepted', 'delivered', 'read'].includes(m.state)}>
                                <button type="button" class="no" onClick={() => revoke(m)}>
                                  <Icon name="trash" />
                                  Delete for everyone
                                </button>
                              </Show>
                            </Menu>
                          </Show>
                          <Show when={m.state === 'failed' && m.from_me}>
                            <button type="button" class="failed small" onClick={() => story(m)}>
                              {m.error_code === 'CANCELLED' ? 'Cancelled before it was sent.' : (m.error ?? 'This message was not sent.')}{' '}
                              <u>What now?</u>
                            </button>
                          </Show>
                        </li>
                      </>
                    );
                  }}
                </For>
                <For each={sending()}>
                  {(s) => (
                    <li class="line mine new">
                      <div class="bubble short">
                        <p class="text" dir="auto">
                          {s.text}
                        </p>
                        <footer class="small num">
                          <time>{clock(s.at)}</time>
                          <Mast state="queued" />
                        </footer>
                      </div>
                    </li>
                  )}
                </For>
              </ol>
            </Show>
          </div>
        </div>
        <Show when={away()}>
          <button type="button" class="btn latest" onClick={() => box.scrollTo({ top: 0, behavior: 'smooth' })}>
            <Icon name="down" size={18} />
            Newest
          </button>
        </Show>
        <Show when={may('send')} fallback={<p class="readonly quiet small">Your key may read, not send.</p>}>
          <form class="write" onSubmit={(e) => (e.preventDefault(), send())}>
            <Show when={reply()}>
              {(m) => (
                <div class="over">
                  <Icon name="reply" size={18} />
                  <span class="cut">
                    <Line text={m().text || kind(m().kind)} />
                  </span>
                  <button type="button" class="icon" aria-label="Do not reply to it" onClick={() => setReply()}>
                    <Icon name="x" size={18} />
                  </button>
                </div>
              )}
            </Show>
            <Show when={files().length}>
              <ul class="over files">
                <For each={files()}>
                  {(f) => (
                    <li class="tag">
                      <Icon name="file" size={16} />
                      <span class="cut">{f.name}</span>
                      <button type="button" aria-label={`Take away ${f.name}`} onClick={() => setFiles(files().filter((x) => x !== f))}>
                        <Icon name="x" size={14} />
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
            <Menu label="Send something else" up button={() => <Icon name="plus" />}>
              <button type="button" onClick={() => pick.click()}>
                <Icon name="clip" />
                Picture, video or file
              </button>
              <button type="button" onClick={() => setExtra('poll')}>
                <Icon name="poll" />
                Poll
              </button>
              <button type="button" onClick={() => setExtra('place')}>
                <Icon name="place" />
                Place
              </button>
              <button type="button" onClick={() => setExtra('contact')}>
                <Icon name="person" />
                Contact
              </button>
              <button type="button" onClick={() => setExtra('later')}>
                <Icon name="clock" />
                Text at a later time
              </button>
            </Menu>
            <input
              type="file"
              multiple
              hidden
              ref={pick}
              onChange={(e) => (add(e.currentTarget.files), (e.currentTarget.value = ''), field.focus())}
            />
            <textarea
              ref={field}
              rows="1"
              dir="auto"
              placeholder="Write a message"
              aria-label="Write a message"
              onKeyDown={press}
              onInput={typing}
              onPaste={(e) => add(e.clipboardData?.files)}
            />
            <button type="submit" class="icon go" aria-label="Send">
              <Icon name="send" />
            </button>
          </form>
        </Show>
      </section>
      <Show when={p.focus} keyed>
        {(message) => (
          <StoryPanel
            id={message}
            state={of(message)?.state}
            name={about().name ?? undefined}
            onClose={close}
            changed={refresh}
            write={(text) => (write(text), close(), field.focus())}
          />
        )}
      </Show>
      <Show when={extra()} keyed>
        {(which) => <ExtraSheet which={which} chat={p.chat} onClose={() => setExtra()} sent={() => (refresh(), p.changed())} />}
      </Show>
      <Show when={person()}>
        <Person chat={about()} onClose={() => setPerson(false)} />
      </Show>
    </>
  );
};
