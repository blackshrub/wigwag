// Answers that go out by themselves, and texts that are kept to use again.
import { createSignal, For, Show } from 'solid-js';
import { ask, miss } from '../api';
import { id, may } from '../state';
import type { Match, Rule, Template } from '../types';
import { Icon } from '../ui/icons';
import { Act, copy, Empty, Field, Head, Sheet, sure, Tick, tell, wrong } from '../ui/parts';
import { Listing, reading } from '../ui/reading';
import { when as at, many } from '../words';
import { Days, here } from './schedules';

const HOW: [Match, string][] = [
  ['contains', 'has one of these words'],
  ['starts_with', 'begins with'],
  ['exact', 'is exactly'],
  ['pattern', 'fits this pattern (regular expression)'],
];
// What people send besides words, in the words of the phone.
const KINDS: [string, string[], string][] = [
  ['any', [], 'any kind'],
  ['voice', ['voice', 'audio'], 'a voice note or other sound'],
  ['image', ['image', 'album', 'video', 'video_note', 'gif'], 'a photo or a video'],
  ['document', ['document'], 'a document'],
  ['location', ['location', 'live_location'], 'a location'],
];
const textOf = (r: { reply?: Rule['reply'] }) =>
  (r.reply && 'text' in r.reply && r.reply.text) || (r.reply && 'caption' in r.reply && r.reply.caption) || '';

const RuleSheet = (p: { rule?: Rule; onClose: () => void; done: () => void }) => {
  const r = p.rule;
  const [every, setEvery] = createSignal(!!r && !r.words?.length);
  const [hours, setHours] = createSignal(!!r?.hours);
  const [days, setDays] = createSignal<number[]>(r?.hours?.days ?? [1, 2, 3, 4, 5]);
  const [first, setFirst] = createSignal(!!r?.first_only);
  let form!: HTMLDivElement;
  const value = (name: string) => form.querySelector<HTMLInputElement>(`[name=${name}]`)?.value.trim() ?? '';
  const save = async () => {
    const words = every()
      ? []
      : value('words')
          .split(/\n|,\s*/)
          .map((w) => w.trim())
          .filter(Boolean);
    if (!every() && !words.length) throw miss('words', 'Write one word or more, or choose every message.');
    if (!value('text')) throw miss('text', 'Write the answer.');
    const wish = {
      name: value('name') || words[0] || 'Every message',
      words,
      match: (value('match') || 'contains') as Match,
      chats: (value('chats') || 'direct') as 'direct',
      kinds: every() ? (KINDS.find(([name]) => name === value('kind'))?.[1] ?? r?.kinds ?? []) : [],
      reply: r?.reply && !('text' in r.reply) ? r.reply : { type: 'text' as const, text: value('text') },
      first_only: first(),
      cooldown_seconds: Number(value('cool')) * 60 || undefined,
      hours: hours()
        ? { days: days(), from: value('from'), until: value('until'), timezone: here, outside: value('side') === 'outside' }
        : null,
    };
    if (r) await ask('PATCH /devices/{device}/rules/{id}', { device: id(), id: r.id, ...wish });
    else await ask('POST /devices/{device}/rules', { device: id(), ...wish });
    p.done();
    p.onClose();
    tell('Saved. It works from the next message on.');
  };
  return (
    <Sheet
      title={r ? 'Change the answer' : 'New automatic reply'}
      onClose={p.onClose}
      foot={
        <Act class="go" run={save}>
          Save
        </Act>
      }
    >
      <div class="form" ref={form}>
        <Field label="When somebody writes in">
          <select class="in" name="chats">
            <For
              each={[
                ['direct', 'a chat with one person'],
                ['groups', 'a group'],
                ['everywhere', 'any chat'],
              ]}
            >
              {([name, word]) => (
                <option value={name} selected={(r?.chats ?? 'direct') === name}>
                  {word}
                </option>
              )}
            </For>
          </select>
        </Field>
        <Tick on={every()} set={setEvery} label="Every message" />
        <Show when={every()}>
          <Field label="And it is">
            <select class="in" name="kind">
              <For each={KINDS}>
                {([name, kinds, word]) => (
                  <option value={name} selected={kinds.join() === (r?.kinds ?? []).join()}>
                    {word}
                  </option>
                )}
              </For>
              <Show when={r?.kinds?.length && !KINDS.some(([, kinds]) => kinds.join() === r.kinds?.join())}>
                <option value="own" selected>
                  {r?.kinds?.join(', ')}
                </option>
              </Show>
            </select>
          </Field>
        </Show>
        <Show when={!every()}>
          <Field label="And the message">
            <select class="in" name="match">
              <For each={HOW}>
                {([name, word]) => (
                  <option value={name} selected={(r?.match ?? 'contains') === name}>
                    {word}
                  </option>
                )}
              </For>
            </select>
          </Field>
          <Field label="Words" hint="Divide them with commas. Large and small letters are the same.">
            <input class="in" name="words" value={r?.words?.join(', ') ?? ''} placeholder="price, how much" />
          </Field>
        </Show>
        <Field label="Answer">
          <textarea class="in" name="text" rows="5" dir="auto">
            {r ? textOf(r) : ''}
          </textarea>
        </Field>
        <Tick on={first()} set={setFirst} label="Only to somebody who writes for the first time" />
        <Tick on={hours()} set={setHours} label="Only at certain hours" />
        <Show when={hours()}>
          <Field label="Which">
            <select class="in" name="side">
              <option value="inside">Within these hours</option>
              <option value="outside" selected={r?.hours?.outside}>
                Outside these hours, such as when you are closed
              </option>
            </select>
          </Field>
          <div class="two">
            <Field label="From">
              <input class="in num" name="from" type="time" value={r?.hours?.from ?? '09:00'} />
            </Field>
            <Field label="Until" hint={here}>
              <input class="in num" name="until" type="time" value={r?.hours?.until ?? '17:00'} />
            </Field>
          </div>
          <Days on={days()} set={setDays} />
        </Show>
        <Field label="Rest for each chat, in minutes" hint="How long it stays quiet after it answered somebody.">
          <input class="in num" name="cool" type="number" min="0" value={r?.cooldown_seconds ? r.cooldown_seconds / 60 : ''} />
        </Field>
        <Field label="Name" hint="Only you see it.">
          <input class="in" name="name" value={r?.name ?? ''} />
        </Field>
      </div>
    </Sheet>
  );
};

const TemplateSheet = (p: { of?: Template; onClose: () => void; done: () => void }) => {
  let name!: HTMLInputElement;
  let text!: HTMLTextAreaElement;
  const save = async () => {
    const it = name.value
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, '-');
    if (!it) throw miss('name', 'Give it a name.');
    if (!text.value.trim()) throw miss('text', 'Write the text.');
    await ask('PUT /templates/{id}', { id: it, content: { type: 'text', text: text.value } });
    p.done();
    p.onClose();
    tell('Saved.');
  };
  return (
    <Sheet
      title={p.of ? 'Change the template' : 'New template'}
      onClose={p.onClose}
      foot={
        <Act class="go" run={save}>
          Save
        </Act>
      }
    >
      <div class="form">
        <Field label="Name" hint="Your programs send it by this name.">
          <input class="in" name="name" ref={name} value={p.of?.id ?? ''} readOnly={!!p.of} placeholder="order-ready" />
        </Field>
        <Field
          label="Text"
          hint={
            <>
              A place such as <code>{'{{name}}'}</code> is filled in when it is sent.
            </>
          }
        >
          <textarea class="in" name="text" ref={text} rows="7" dir="auto">
            {p.of ? textOf({ reply: p.of.content }) : ''}
          </textarea>
        </Field>
      </div>
    </Sheet>
  );
};

export const Replies = () => {
  const [editing, setEditing] = createSignal<Rule | true>();
  const [writing, setWriting] = createSignal<Template | true>();
  const rules = reading<Rule>(
    () => ask('GET /devices/{device}/rules', { device: id() }, { quiet: true }),
    id,
    (e) => e.device === id() && e.event === 'message',
  );
  const templates = reading<Template>(
    () => ask('GET /templates', {}, { quiet: true }),
    () => 1,
  );
  const drop = async (r: Rule) => {
    if (!(await sure(`Delete “${r.name}”?`, 'It stops answering at once. To rest it for a while, turn it off.', 'Delete'))) return;
    await ask('DELETE /devices/{device}/rules/{id}', { device: id(), id: r.id });
    await rules.read();
  };
  return (
    <>
      <div class="page">
        <Head
          title="Automatic replies"
          about="An answer goes out by itself when a message fits. They are tried from top to bottom, and only the first one that fits answers."
        >
          <Show when={may('manage')}>
            <button type="button" class="btn go" onClick={() => setEditing(true)}>
              <Icon name="plus" size={18} />
              New reply
            </button>
          </Show>
        </Head>
        <Listing
          of={rules}
          empty={
            <Empty icon="reply" title="Nothing answers by itself">
              <p>Begin with the question you get most, such as your opening hours or a price.</p>
            </Empty>
          }
        >
          <ul class="rows">
            <For each={rules.all}>
              {(r) => (
                <li class="cells rule">
                  <div>
                    <b>{r.name}</b>
                    <p class="quiet small">
                      {r.words?.length
                        ? `${HOW.find(([m]) => m === (r.match ?? 'contains'))?.[1]}: ${r.words.join(', ')}`
                        : 'every message'}
                      {r.first_only ? ', first time only' : ''}
                      {r.hours ? `, ${r.hours.outside ? 'outside' : 'within'} ${r.hours.from} to ${r.hours.until}` : ''}
                    </p>
                    <p class="cut" dir="auto">
                      {textOf(r) || (r.react ? `Reacts with ${r.react}` : 'Passes it on')}
                    </p>
                    <p class="quiet small num">
                      {r.hits ? `Answered ${many(r.hits, 'time')}, last ${at(r.last_at ?? 0)}` : 'Has not answered yet'}
                    </p>
                  </div>
                  <Show when={may('manage')}>
                    <span class="row">
                      <input
                        class="lever"
                        type="checkbox"
                        role="switch"
                        aria-checked={!r.paused}
                        checked={!r.paused}
                        aria-label={`${r.name} is on`}
                        onChange={(e) =>
                          ask('PATCH /devices/{device}/rules/{id}', { device: id(), id: r.id, paused: !e.currentTarget.checked }).then(
                            rules.read,
                            wrong,
                          )
                        }
                      />
                      <button type="button" class="icon" aria-label={`Change ${r.name}`} onClick={() => setEditing(r)}>
                        <Icon name="edit" />
                      </button>
                      <button type="button" class="icon" aria-label={`Delete ${r.name}`} onClick={() => drop(r).catch(wrong)}>
                        <Icon name="trash" />
                      </button>
                    </span>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Listing>
        <section class="form">
          <header class="head">
            <div>
              <h2>Templates</h2>
              <p class="quiet">Texts your programs send by name, with places to fill in.</p>
            </div>
            <Show when={may('manage')}>
              <button type="button" class="btn" onClick={() => setWriting(true)}>
                <Icon name="plus" size={18} />
                New template
              </button>
            </Show>
          </header>
          <Listing of={templates} empty={<p class="quiet">No templates yet.</p>}>
            <ul class="rows">
              <For each={templates.all}>
                {(t) => (
                  <li class="cells rule">
                    <div>
                      <button type="button" class="mono" onClick={() => copy(t.id)} title="Copy">
                        {t.id}
                      </button>
                      <p class="cut" dir="auto">
                        {textOf({ reply: t.content }) || t.content.type}
                      </p>
                      <p class="quiet small">{t.variables.length ? `Fill in: ${t.variables.join(', ')}` : 'Nothing to fill in'}</p>
                    </div>
                    <Show when={may('manage')}>
                      <span class="row">
                        <button type="button" class="icon" aria-label={`Change ${t.id}`} onClick={() => setWriting(t)}>
                          <Icon name="edit" />
                        </button>
                        <button
                          type="button"
                          class="icon"
                          aria-label={`Delete ${t.id}`}
                          onClick={async () =>
                            (await sure(`Delete “${t.id}”?`, 'Programs that send it by this name get an error from then on.', 'Delete')) &&
                            ask('DELETE /templates/{id}', { id: t.id }).then(templates.read, wrong)
                          }
                        >
                          <Icon name="trash" />
                        </button>
                      </span>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </Listing>
        </section>
      </div>
      <Show when={editing()} keyed>
        {(r) => <RuleSheet rule={r === true ? undefined : r} onClose={() => setEditing()} done={() => void rules.read()} />}
      </Show>
      <Show when={writing()} keyed>
        {(t) => <TemplateSheet of={t === true ? undefined : t} onClose={() => setWriting()} done={() => void templates.read()} />}
      </Show>
    </>
  );
};
