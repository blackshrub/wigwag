// What is inside a message, the way people know it from WhatsApp.
import { createSignal, For, type JSX, Match, Show, Switch } from 'solid-js';
import { address, ask } from '../api';
import type { Content, Message } from '../types';
import { count, kind, moment, phone } from '../words';
import { Icon } from './icons';
import { Act } from './parts';

const MARKS: [RegExp, (inside: JSX.Element) => JSX.Element][] = [
  [/```([\s\S]+?)```/, (x) => <code>{x}</code>],
  [/`([^`\n]+)`/, (x) => <code>{x}</code>],
  [/(?<![\p{L}\p{N}*])\*(?!\s)([^*\n]+?)(?<!\s)\*(?![\p{L}\p{N}*])/u, (x) => <b>{x}</b>],
  [/(?<![\p{L}\p{N}_])_(?!\s)([^_\n]+?)(?<!\s)_(?![\p{L}\p{N}_])/u, (x) => <i>{x}</i>],
  [/(?<![\p{L}\p{N}~])~(?!\s)([^~\n]+?)(?<!\s)~(?![\p{L}\p{N}~])/u, (x) => <s>{x}</s>],
];
const LINK = /https?:\/\/[^\s<>"]+[^\s<>"'.,;:!?)\]]/;

/** The first thing found decides, and what stands before and after it is read again. */
const read = (text: string, links = true): JSX.Element => {
  let found: { at: number; long: number; node: JSX.Element } | undefined;
  const link = links && LINK.exec(text);
  if (link)
    found = {
      at: link.index,
      long: link[0].length,
      node: (
        <a href={link[0]} target="_blank" rel="noreferrer noopener">
          {link[0]}
        </a>
      ),
    };
  for (const [mark, make] of MARKS) {
    const m = mark.exec(text);
    if (m && (!found || m.index < found.at))
      found = { at: m.index, long: m[0].length, node: make(mark === MARKS[0][0] || mark === MARKS[1][0] ? m[1] : read(m[1], links)) };
  }
  if (!found) return text;
  return [text.slice(0, found.at), found.node, read(text.slice(found.at + found.long), links)];
};
export const Text = (p: { text: string }) => (
  <p class="text" dir="auto">
    {read(p.text)}
  </p>
);

/** The same on one line, inside something that is a link or a button itself. */
export const Line = (p: { text: string }) => <>{read(p.text, false)}</>;

const fileOf = (m: Message) => address(`devices/${encodeURIComponent(m.device_id)}/messages/${encodeURIComponent(m.id)}/file`);
const Missing = () => <p class="quiet small">This file is not here any more. The phone may still have it.</p>;

const Votes = (p: { message: Message; options: string[] }) => {
  const [votes, setVotes] = createSignal<{ option: string; count: number }[]>();
  const most = () => Math.max(1, ...(votes()?.map((v) => v.count) ?? []));
  const load = async () =>
    setVotes(await ask('GET /devices/{device}/messages/{id}/votes', { device: p.message.device_id, id: p.message.id }));
  return (
    <>
      <ul class="options">
        <For each={p.options}>
          {(option) => {
            const n = () => votes()?.find((v) => v.option === option)?.count;
            return (
              <li>
                <span>{option}</span>
                <Show when={n() !== undefined}>
                  <b class="num">{n()}</b>
                  <meter min="0" max={most()} value={n()} aria-label={`${n()} votes for ${option}`} />
                </Show>
              </li>
            );
          }}
        </For>
      </ul>
      <Show when={!votes()}>
        <Act class="plain slim" run={load}>
          Show the votes
        </Act>
      </Show>
    </>
  );
};

const LOST: Record<string, string> = {
  waiting: 'This message came without its text. WhatsApp was asked to send it again.',
  view_once: 'This can be opened once, and only on the phone.',
  phone_only: 'WhatsApp shows this message only on the phone.',
  fault: 'Wigwag could not read this message. The log says why. It is on the phone.',
};

type Of<T extends string> = Extract<Content, { type: T }>;
export const Inside = (p: { message: Message }) => {
  const c = () => p.message.content;
  const as = <T extends string>(...types: T[]) => {
    const content = c();
    return content && (types as string[]).includes(content.type) ? (content as Of<T>) : undefined;
  };
  const [gone, setGone] = createSignal(false);
  const src = () => fileOf(p.message);
  const caption = () => p.message.text;
  const lost = () => setGone(true);
  return (
    <Switch
      fallback={
        <>
          <Show when={c()?.type !== 'text' && p.message.kind !== 'text'}>
            <p class="quiet small">{kind(p.message.kind)}</p>
          </Show>
          <Show when={caption()}>{(t) => <Text text={t()} />}</Show>
        </>
      }
    >
      <Match when={p.message.deleted_at}>
        <p class="quiet">
          <i>This message was deleted.</i>
        </p>
      </Match>
      <Match when={as('unreadable')}>
        {(x) => (
          <p class="quiet">
            <i>{LOST[x().reason] ?? LOST.waiting}</i>
          </p>
        )}
      </Match>
      <Match when={gone()}>
        <Missing />
      </Match>
      <Match when={as('image', 'sticker')}>
        {(x) => (
          <>
            <a href={src()} target="_blank" rel="noopener" class={x().type}>
              <img src={src()} alt={caption() || kind(x().type)} loading="lazy" decoding="async" onError={lost} />
            </a>
            <Show when={x().type === 'image' && caption()}>
              <Text text={caption()!} />
            </Show>
          </>
        )}
      </Match>
      <Match when={as('video', 'gif', 'video_note')}>
        {(x) => (
          <>
            <video class={x().type} src={src()} controls preload="metadata" onError={lost} />
            <Show when={caption()}>
              <Text text={caption()!} />
            </Show>
          </>
        )}
      </Match>
      <Match when={as('voice', 'audio')}>
        <audio src={src()} controls preload="none" onError={lost} />
      </Match>
      <Match when={as('document')}>
        {(x) => (
          <>
            <a class="doc" href={src()} download={x().file.name ?? ''}>
              <Icon name="file" />
              <span class="cut">{x().file.name ?? 'Document'}</span>
              <Icon name="down2" size={18} />
            </a>
            <Show when={x().caption}>
              <Text text={x().caption!} />
            </Show>
          </>
        )}
      </Match>
      <Match when={as('location', 'live_location')}>
        {(x) => (
          <a
            class="doc"
            href={`https://www.openstreetmap.org/?mlat=${x().latitude}&mlon=${x().longitude}#map=16/${x().latitude}/${x().longitude}`}
            target="_blank"
            rel="noreferrer noopener"
          >
            <Icon name="place" />
            <span>
              <b>{('name' in x() && (x() as Of<'location'>).name) || kind(x().type)}</b>
              <br />
              <span class="quiet small num">
                {x().latitude.toFixed(5)}, {x().longitude.toFixed(5)}
              </span>
            </span>
          </a>
        )}
      </Match>
      <Match when={as('contacts')}>
        {(x) => (
          <For each={x().contacts}>
            {(who) => (
              <div class="doc">
                <Icon name="person" />
                <span>
                  <b>{who.name}</b>
                  <br />
                  <span class="quiet small num">{phone(who.phone)}</span>
                </span>
              </div>
            )}
          </For>
        )}
      </Match>
      <Match when={as('poll', 'quiz')}>
        {(x) => (
          <>
            <b>{x().question}</b>
            <Votes message={p.message} options={x().options} />
          </>
        )}
      </Match>
      <Match when={as('event')}>
        {(x) => (
          <div class="doc">
            <Icon name="clock" />
            <span>
              <b>{x().name}</b>
              <br />
              <span class="quiet small">
                {moment(x().starts_at)}
                {x().place?.name ? `, ${x().place?.name}` : ''}
              </span>
              <Show when={x().description}>
                <br />
                {x().description}
              </Show>
            </span>
          </div>
        )}
      </Match>
      <Match when={as('buttons')}>
        {(x) => (
          <>
            <Show when={x().title}>
              <b>{x().title}</b>
            </Show>
            <Text text={x().text} />
            <Show when={x().footer}>
              <p class="quiet small">{x().footer}</p>
            </Show>
            <div class="taps">
              <For each={x().buttons}>{(b) => <span>{b.text}</span>}</For>
            </div>
          </>
        )}
      </Match>
      <Match when={as('list')}>
        {(x) => (
          <>
            <Text text={x().text} />
            <details>
              <summary>{x().button}</summary>
              <ul class="options">
                <For each={x().sections.flatMap((s) => s.rows)}>
                  {(r) => (
                    <li>
                      <span>{r.title}</span>
                    </li>
                  )}
                </For>
              </ul>
            </details>
          </>
        )}
      </Match>
      <Match when={as('product')}>
        {(x) => (
          <div class="doc">
            <Icon name="file" />
            <span>
              <b>{x().title}</b>
              <Show when={x().price}>
                <br />
                <span class="num">
                  {x().currency} {count(x().price!)}
                </span>
              </Show>
            </span>
          </div>
        )}
      </Match>
      <Match when={as('link')}>
        {(x) => (
          <>
            <Show when={x().text}>
              <Text text={x().text!} />
            </Show>
            <a class="doc" href={/^https?:/.test(x().url) ? x().url : undefined} target="_blank" rel="noreferrer noopener">
              <Icon name="right" />
              <span>
                <b>{x().title ?? x().url}</b>
                <Show when={x().description}>
                  <br />
                  <span class="quiet small">{x().description}</span>
                </Show>
              </span>
            </a>
          </>
        )}
      </Match>
    </Switch>
  );
};
