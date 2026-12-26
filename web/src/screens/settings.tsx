// What a number does by itself. Each change is saved at once.
import { createResource, For, Show } from 'solid-js';
import { createStore, reconcile, unwrap } from 'solid-js/store';
import { ask } from '../api';
import type { DeviceSettings } from '../types';
import { Field, Switch, tell, wrong } from '../ui/parts';
import { Days, here } from './schedules';

export const Settings = (p: { device: string; may: boolean }) => {
  const [s, set] = createStore({} as DeviceSettings);
  const [ready] = createResource(
    () => p.device,
    (device) => ask('GET /devices/{device}/settings', { device }, { quiet: true }).then((all) => (set(reconcile(all)), true)),
  );
  // Only what was changed is drawn again, so an answer never wipes what somebody is typing in another field.
  const save = (change: Partial<DeviceSettings>) => {
    const same = (from: DeviceSettings) =>
      Object.fromEntries(Object.keys(change).map((k) => [k, from[k as keyof DeviceSettings]])) as Partial<DeviceSettings>;
    const before = same(unwrap(s));
    set(change);
    return ask('PATCH /devices/{device}/settings', { device: p.device, ...change }).then(
      (all) => (set(same(all)), tell('Saved.')),
      (e) => (wrong(e), set(before)),
    );
  };
  const words = (e: Event) =>
    (e.currentTarget as HTMLInputElement).value
      .split(',')
      .map((w) => w.trim())
      .filter(Boolean);
  const hours = (change: Partial<NonNullable<DeviceSettings['send_hours']>>) =>
    s.send_hours && save({ send_hours: { ...unwrap(s.send_hours), ...change } });
  const limit = (e: Event) =>
    (e.currentTarget as HTMLInputElement).value === '' ? null : Number((e.currentTarget as HTMLInputElement).value);
  return (
    <Show when={ready()}>
      <fieldset class="settings" disabled={!p.may}>
        <h2>What this number does by itself</h2>
        <Switch
          label="Refuse calls"
          hint="The other side hears that nobody answers."
          on={!!s.reject_calls}
          set={(on) => save({ reject_calls: on })}
        />
        <Show when={s.reject_calls}>
          <Field label="And write them">
            <input
              class="in"
              value={s.reject_call_reply ?? ''}
              placeholder="We cannot take calls. Please write to us."
              onChange={(e) => save({ reject_call_reply: e.currentTarget.value.trim() || null })}
            />
          </Field>
        </Show>
        <Switch
          label="Mark messages as read by itself"
          hint="People see at once that it was read, also when nobody looked."
          on={!!s.mark_read}
          set={(on) => save({ mark_read: on })}
        />
        <Switch
          label="Show this number as online all the time"
          hint="Its phone stays silent for new messages then."
          on={!!s.show_online}
          set={(on) => save({ show_online: on })}
        />
        <Switch
          label="Keep groups out"
          hint="Messages of groups are not stored and not told to your programs."
          on={!!s.ignore_groups}
          set={(on) => save({ ignore_groups: on })}
        />
        <Switch label="Keep status updates out" on={!!s.ignore_statuses} set={(on) => save({ ignore_statuses: on })} />
        <Switch
          label="Only send from this number"
          hint="What people write to it stays on the phone. It is not stored here, not told to your programs, and no reply goes out by itself."
          on={!!s.only_send}
          set={(on) => save({ only_send: on })}
        />
        <Field label="Name on the phone" hint="What WhatsApp shows under Linked devices. It counts the next time you link the number.">
          <input
            class="in"
            maxlength="40"
            placeholder="Wigwag"
            value={s.name_on_phone ?? ''}
            onChange={(e) => save({ name_on_phone: e.currentTarget.value.trim() || null })}
          />
        </Field>
        <h2>Sending hours</h2>
        <Switch
          label="Write to people only at certain hours"
          hint="Outside of them a message waits for the next opening. Answers to somebody who wrote in the last 24 hours go out at any time."
          on={!!s.send_hours}
          set={(on) => save({ send_hours: on ? { days: [], from: '08:00', until: '20:00', timezone: here, outside: false } : null })}
        />
        {/* Read from the settings and not from an argument, which is gone the moment the switch goes off. */}
        <Show when={s.send_hours}>
          <div class="two">
            <For
              each={
                [
                  ['from', 'From'],
                  ['until', 'Until'],
                ] as const
              }
            >
              {([name, word]) => (
                <Field label={word} hint={name === 'until' ? s.send_hours?.timezone : undefined}>
                  <input
                    class="in num"
                    type="time"
                    value={s.send_hours?.[name]}
                    onChange={(e) => e.currentTarget.value && hours({ [name]: e.currentTarget.value })}
                  />
                </Field>
              )}
            </For>
          </div>
          <Days
            on={s.send_hours?.days?.length ? s.send_hours.days : [1, 2, 3, 4, 5, 6, 7]}
            set={(days) => days.length && hours({ days })}
          />
        </Show>
        <h2>Safety</h2>
        <Switch
          label="Let another number take over this device"
          hint="It gets the chats that are here. Without this, another number that scans the code is unlinked again."
          on={!!s.allow_other_number}
          set={(on) => save({ allow_other_number: on })}
        />
        <div class="two">
          <Field label="New people each day" hint="Empty takes the limit of the server. 0 means no limit.">
            <input
              class="in num"
              type="number"
              min="0"
              value={s.new_chats_per_day ?? ''}
              onChange={(e) => save({ new_chats_per_day: limit(e) })}
            />
          </Field>
          <Field label="New people each minute" hint="WhatsApp punishes writing to many strangers fast. 0 means no limit.">
            <input
              class="in num"
              type="number"
              min="0"
              value={s.new_chats_per_minute ?? ''}
              onChange={(e) => save({ new_chats_per_minute: limit(e) })}
            />
          </Field>
        </div>
        <Field
          label="Test this number every so many hours"
          hint="It sends a message to itself and deletes it. Without an answer it connects again. Empty or 0 means never."
        >
          <input
            class="in num"
            type="number"
            min="0"
            max="168"
            value={s.self_test_hours || ''}
            onChange={(e) => save({ self_test_hours: Number(e.currentTarget.value) || 0 })}
          />
        </Field>
        <Field
          label="Report a lost connection after so many seconds"
          hint="Your programs hear nothing of one that is back sooner. Empty or 0 reports each one at once."
        >
          <input
            class="in num"
            type="number"
            min="0"
            value={s.tell_offline_after || ''}
            onChange={(e) => save({ tell_offline_after: Number(e.currentTarget.value) || 0 })}
          />
        </Field>
        <Field label="Words that mean “no more news”" hint="Whoever sends one of them is left out of every blast.">
          <input class="in" value={s.opt_out_words?.join(', ') ?? ''} onChange={(e) => save({ opt_out_words: words(e) })} />
        </Field>
        <Field label="Answer to them">
          <input class="in" value={s.opt_out_reply ?? ''} onChange={(e) => save({ opt_out_reply: e.currentTarget.value.trim() || null })} />
        </Field>
        <Field label="Words that mean “send me news again”">
          <input class="in" value={s.opt_in_words?.join(', ') ?? ''} onChange={(e) => save({ opt_in_words: words(e) })} />
        </Field>
      </fieldset>
    </Show>
  );
};
