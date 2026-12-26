// Who may use this gateway, and what each of them may do.
import { createSignal, For, Show } from 'solid-js';
import { ask, miss, Refusal } from '../api';
import { devices } from '../state';
import type { Key, NewKey, Scope } from '../types';
import { Icon } from '../ui/icons';
import { Act, copy, Empty, Field, Head, Note, Sheet, sure, Tick, tell } from '../ui/parts';
import { Listing, reading } from '../ui/reading';
import { count, inText, phone } from '../words';
import { Days, here } from './schedules';

const MAY: [Scope, string, string][] = [
  ['read', 'Read', 'Chats, messages, contacts and groups.'],
  ['send', 'Send', 'Messages, schedules, blasts and calls.'],
  ['manage', 'Change', 'Groups, contacts, automatic replies and settings.'],
  ['privacy', 'Privacy', 'Who sees the picture and the last time online.'],
  ['delete', 'Delete', 'Messages and what is known about a person.'],
  ['session', 'Link numbers', 'Link, log out and remove a number.'],
  ['admin', 'Everything of the server', 'Keys and webhooks. Whoever has this can give out more keys.'],
];

const NewSheet = (p: { onClose: () => void; done: (key: NewKey) => void }) => {
  const [may, setMay] = createSignal<Scope[]>(['read', 'send']);
  const [all, setAll] = createSignal(true);
  const [only, setOnly] = createSignal<string[]>([]);
  const [asks, setAsks] = createSignal(false);
  const [hours, setHours] = createSignal(false);
  const [days, setDays] = createSignal([1, 2, 3, 4, 5]);
  let form!: HTMLDivElement;
  const value = (name: string) => form.querySelector<HTMLInputElement>(`[name=${name}]`)?.value.trim() ?? '';
  const save = async () => {
    if (!value('name')) throw miss('name', 'Give it the name of the person or program that uses it.');
    if (!may().length) throw new Refusal(400, 'EMPTY', 'Choose what it may do.');
    if (!all() && !only().length) throw new Refusal(400, 'EMPTY', 'Choose a number, or all of them.');
    const to = value('to')
      .split(/[\n,]+/)
      .map((x) => x.replace(/[^\d@.a-z]/g, ''))
      .filter(Boolean);
    const limits = {
      approval: asks() || undefined,
      messages_per_day: Number(value('most')) || undefined,
      only_to: to.length ? to : undefined,
      hours: hours() ? { days: days(), from: value('from'), until: value('until'), timezone: here } : undefined,
    };
    const key = await ask('POST /keys', {
      name: value('name'),
      permissions: may(),
      devices: all() ? undefined : only(),
      expires_at: value('ends') ? Math.floor(new Date(`${value('ends')}T23:59`).getTime() / 1000) : undefined,
      limits: Object.values(limits).some((x) => x !== undefined) ? limits : undefined,
    });
    p.onClose();
    p.done(key);
  };
  return (
    <Sheet
      title="New key"
      onClose={p.onClose}
      foot={
        <Act class="go" run={save}>
          Make the key
        </Act>
      }
    >
      <div class="form" ref={form}>
        <Field label="For" hint="The person or the program that uses it.">
          <input class="in" name="name" maxlength="60" placeholder="Web shop" />
        </Field>
        <section class="ticks">
          <h3>It may</h3>
          <For each={MAY}>
            {([name, word, hint]) => (
              <Tick
                on={may().includes(name)}
                set={(on) => setMay(on ? [...may(), name] : may().filter((x) => x !== name))}
                label={word}
                hint={hint}
              />
            )}
          </For>
        </section>
        <section class="ticks">
          <h3>With</h3>
          <Tick on={all()} set={setAll} label="All numbers, also those that come later" />
          <Show when={!all()}>
            <For each={devices}>
              {(d) => (
                <Tick
                  on={only().includes(d.id)}
                  set={(on) => setOnly(on ? [...only(), d.id] : only().filter((x) => x !== d.id))}
                  label={d.name ?? d.id}
                  hint={d.jid ? phone(d.jid) : 'Not linked yet'}
                />
              )}
            </For>
          </Show>
        </section>
        <Show when={may().includes('send')}>
          <section class="form">
            <h3>Limits</h3>
            <Tick
              on={asks()}
              set={setAsks}
              label="A person says yes to each message first"
              hint="Good for a robot. The messages wait in the Outbox."
            />
            <div class="two">
              <Field label="Messages each day" hint="Empty means no limit.">
                <input class="in num" name="most" type="number" min="1" />
              </Field>
              <Field label="Ends on" hint="Empty means never.">
                <input class="in num" name="ends" type="date" />
              </Field>
            </div>
            <Field label="Only to" hint="Numbers or groups, one on each line. Empty means anyone.">
              <textarea class="in num" name="to" rows="2" />
            </Field>
            <Tick on={hours()} set={setHours} label="Only at certain hours" />
            <Show when={hours()}>
              <div class="two">
                <Field label="From">
                  <input class="in num" name="from" type="time" value="08:00" />
                </Field>
                <Field label="Until" hint={here}>
                  <input class="in num" name="until" type="time" value="20:00" />
                </Field>
              </div>
              <Days on={days()} set={setDays} />
            </Show>
          </section>
        </Show>
      </div>
    </Sheet>
  );
};

/** The key that was just made. It waits here, also on another screen, until somebody says that they have it. */
const [fresh, setFresh] = createSignal<NewKey>();
addEventListener('beforeunload', (e) => fresh() && e.preventDefault());

export const Keys = () => {
  const [making, setMaking] = createSignal(false);
  const list = reading<Key>(
    () => ask('GET /keys', {}, { quiet: true }),
    () => 1,
  );
  const end = (k: Key) => async () => {
    if (
      !(await sure(
        `End the key “${k.name}”?`,
        'Whoever uses it is refused from now on, also in this dashboard. This cannot be undone.',
        'End it',
      ))
    )
      return;
    await ask('DELETE /keys/{id}', { id: k.id });
    await list.read();
    tell('The key no longer works.');
  };
  const limits = (k: Key) =>
    [
      k.limits?.approval && 'asks first',
      k.limits?.messages_per_day && `${count(k.limits.messages_per_day)} messages a day`,
      k.limits?.only_to?.length &&
        `only to ${k.limits.only_to.length === 1 ? phone(k.limits.only_to[0]) : `${k.limits.only_to.length} chats`}`,
      k.limits?.hours && `${k.limits.hours.from} to ${k.limits.hours.until}`,
      k.expires_at && `ends ${inText(k.expires_at)}`,
    ]
      .filter(Boolean)
      .join(', ');
  return (
    <>
      <div class="page">
        <Head
          title="Keys"
          about="Give each person and each program a key of its own. Then you can see who may do what, and end one without the others."
        >
          <button type="button" class="btn go" onClick={() => setMaking(true)}>
            <Icon name="plus" size={18} />
            New key
          </button>
        </Head>
        <Show when={fresh()}>
          {(k) => (
            <Note kind="good" icon="key">
              <b>Copy the key of {k().name} now.</b> It is shown only this once.
              <div class="secret">
                <code>{k().secret}</code>
                <button type="button" class="btn go" onClick={() => copy(k().secret, 'The key is copied')}>
                  <Icon name="copy" size={18} />
                  Copy
                </button>
                <button type="button" class="btn" onClick={() => setFresh()}>
                  I have it
                </button>
              </div>
            </Note>
          )}
        </Show>
        <Listing
          of={list}
          empty={
            <Empty icon="key" title="Only the first key so far">
              <p>That key may do everything. Make one for each program, with only what it needs.</p>
            </Empty>
          }
        >
          <ul class="rows">
            <For each={list.all}>
              {(k) => (
                <li class="cells rule">
                  <div>
                    <b>{k.name}</b>
                    <p class="small">
                      {MAY.filter(([s]) => k.permissions.includes(s))
                        .map(([, word]) => word)
                        .join(', ')}
                    </p>
                    <p class="quiet small">
                      {k.devices.length ? `Only ${k.devices.join(', ')}` : 'All numbers'}
                      {limits(k) ? `, ${limits(k)}` : ''}. Made {inText(k.created_at)}.{' '}
                      {k.last_used_at ? `Last used ${inText(k.last_used_at)}.` : 'Not used yet.'}
                    </p>
                  </div>
                  <Act class="no plain" run={end(k)}>
                    End it
                  </Act>
                </li>
              )}
            </For>
          </ul>
        </Listing>
      </div>
      <Show when={making()}>
        <NewSheet onClose={() => setMaking(false)} done={(k) => (setFresh(k), void list.read())} />
      </Show>
    </>
  );
};
