// Messages that go out by the clock, once or again and again.
import { createSignal, For, Show } from 'solid-js';
import { ask, miss } from '../api';
import { id, may } from '../state';
import type { Repeat, Schedule } from '../types';
import { Icon } from '../ui/icons';
import { Act, Empty, Field, Head, Note, Sheet, sure, tell } from '../ui/parts';
import { Listing, reading } from '../ui/reading';
import { inText, kind, many, phone } from '../words';
import { local } from './extras';

export const DAYS = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
const EVERY: [Repeat, string][] = [
  ['once', 'Once'],
  ['hourly', 'Every hour'],
  ['daily', 'Every day'],
  ['weekly', 'Every week'],
  ['monthly', 'Every month'],
];
const STATUS: Record<string, [string, string]> = {
  active: ['On', 'good'],
  waiting: ['On', 'good'],
  paused: ['Paused', 'ask'],
  done: ['Done', ''],
  completed: ['Done', ''],
  cancelled: ['Stopped', ''],
  failed: ['Failed', 'bad'],
};
/** Which days of the week, counted from Monday as 1. Sunday is 7 here, and 0 is Sunday as well. */
export const Days = (p: { on: number[]; set: (days: number[]) => void }) => {
  const on = () => p.on.map((d) => d || 7);
  return (
    <div class="days" role="group" aria-label="Days of the week">
      <For each={DAYS}>
        {(word, n) => (
          <button
            type="button"
            aria-pressed={on().includes(n() + 1)}
            onClick={() => p.set(on().includes(n() + 1) ? on().filter((d) => d !== n() + 1) : [...on(), n() + 1].sort())}
          >
            {word}
          </button>
        )}
      </For>
    </div>
  );
};
export const here = Intl.DateTimeFormat().resolvedOptions().timeZone;

const NewSheet = (p: { onClose: () => void; done: () => void }) => {
  const [repeat, setRepeat] = createSignal<Repeat>('once');
  const [days, setDays] = createSignal<number[]>([]);
  let form!: HTMLDivElement;
  const value = (name: string) => form.querySelector<HTMLInputElement>(`[name=${name}]`)?.value.trim() ?? '';
  const save = async () => {
    const at = Math.floor(new Date(value('at')).getTime() / 1000);
    const to = value('to');
    if (!to) throw miss('to', 'Write who gets it.');
    if (!value('text')) throw miss('text', 'Write the text.');
    if (!(at > Date.now() / 1000)) throw miss('at', 'Choose a time that is still to come.');
    await ask('POST /devices/{device}/schedules', {
      device: id(),
      to: to.includes('@') ? to : to.replace(/\D/g, ''),
      content: { type: 'text', text: value('text') },
      first_at: at,
      repeat: repeat(),
      weekdays: repeat() === 'weekly' && days().length ? days() : undefined,
      timezone: here,
      most: Number(value('most')) || undefined,
      name: value('name') || undefined,
    });
    p.done();
    p.onClose();
    tell('Planned.');
  };
  return (
    <Sheet
      title="New schedule"
      onClose={p.onClose}
      foot={
        <Act class="go" run={save}>
          Plan it
        </Act>
      }
    >
      <div class="form" ref={form}>
        <Field label="To" hint="A number with its country code, or the id of a group.">
          <input class="in num" name="to" />
        </Field>
        <Field label="Text">
          <textarea class="in" name="text" rows="5" dir="auto" />
        </Field>
        <div class="two">
          <Field label="First time" hint={here}>
            <input class="in num" name="at" type="datetime-local" min={local(Date.now())} value={local(Date.now() + 3_600_000)} />
          </Field>
          <Field label="Again">
            <select class="in" onChange={(e) => setRepeat(e.currentTarget.value as Repeat)}>
              <For each={EVERY}>{([name, word]) => <option value={name}>{word}</option>}</For>
            </select>
          </Field>
        </div>
        <Show when={repeat() === 'weekly'}>
          <Field label="On" hint="Leave all out for the day of the first time.">
            <Days on={days()} set={setDays} />
          </Field>
        </Show>
        <Show when={repeat() !== 'once'}>
          <Field label="Stop after" hint="How many times. Leave it empty to go on until you stop it.">
            <input class="in num" name="most" type="number" min="1" />
          </Field>
        </Show>
        <Field label="Name" hint="Only you see it.">
          <input class="in" name="name" />
        </Field>
      </div>
    </Sheet>
  );
};

export const Schedules = () => {
  const [making, setMaking] = createSignal(false);
  const list = reading<Schedule>(
    () => ask('GET /devices/{device}/schedules', { device: id() }, { quiet: true }),
    id,
    (e) => e.device === id() && e.event === 'message.state',
  );
  const act = (s: Schedule, word: 'pause' | 'resume' | 'cancel') => async () => {
    if (
      word === 'cancel' &&
      s.repeat !== 'once' &&
      !(await sure('Stop this schedule for good?', 'It cannot be started again. To rest it for a while, pause it.', 'Stop it'))
    )
      return;
    await ask(`POST /devices/{device}/schedules/{id}/${word}` as 'POST /devices/{device}/schedules/{id}/pause', { device: id(), id: s.id });
    await list.read();
  };
  const rule = (s: Schedule) =>
    [EVERY.find(([r]) => r === (s.repeat ?? 'once'))?.[1], s.weekdays?.length ? s.weekdays.map((d) => DAYS[(d + 6) % 7]).join(', ') : '']
      .filter(Boolean)
      .join(': ');
  return (
    <>
      <div class="page">
        <Head title="Schedules" about="Reminders, opening hours, the news of every Friday.">
          <Show when={may('send')}>
            <button type="button" class="btn go" onClick={() => setMaking(true)}>
              <Icon name="plus" size={18} />
              New schedule
            </button>
          </Show>
        </Head>
        <Listing
          of={list}
          empty={
            <Empty icon="clock" title="Nothing is planned">
              <p>A schedule sends a message at a time you choose, once or every hour, day, week or month.</p>
            </Empty>
          }
        >
          <ul class="rows">
            <For each={list.all}>
              {(s) => (
                <li class="cells plan">
                  <b class="cut" dir="auto">
                    {s.name || ('text' in s.content && s.content.text) || kind(s.content.type)}
                  </b>
                  <span class={`tag ${STATUS[s.status]?.[1] ?? ''}`}>{STATUS[s.status]?.[0] ?? s.status}</span>
                  <span class="quiet small">
                    {rule(s)}, to <span class="num">{phone(s.to)}</span>. {s.next_run_at ? `Next: ${inText(s.next_run_at)}.` : ''}{' '}
                    {s.runs ? `Sent ${many(s.runs, 'time')}.` : ''}
                  </span>
                  <Show when={may('send') && s.next_run_at !== undefined && !['done', 'completed', 'cancelled'].includes(s.status)}>
                    <span class="row">
                      <Show
                        when={s.status === 'paused'}
                        fallback={
                          <Act class="plain" icon="pause" run={act(s, 'pause')}>
                            Pause
                          </Act>
                        }
                      >
                        <Act class="plain" icon="play" run={act(s, 'resume')}>
                          Go on
                        </Act>
                      </Show>
                      <Act class="plain no" icon="stop" run={act(s, 'cancel')}>
                        Stop
                      </Act>
                    </span>
                  </Show>
                  <Show when={s.last_error}>
                    <span class="why">
                      <Note kind="bad">{s.last_error}</Note>
                    </span>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Listing>
      </div>
      <Show when={making()}>
        <NewSheet onClose={() => setMaking(false)} done={() => void list.read()} />
      </Show>
    </>
  );
};
