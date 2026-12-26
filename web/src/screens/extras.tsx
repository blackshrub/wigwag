// The kinds of message that need more than a line of text.
import { createSignal, Index, Match, Switch } from 'solid-js';
import { ask, Refusal } from '../api';
import { id } from '../state';
import { Act, Field, Sheet, Tick, tell } from '../ui/parts';

export type Extra = 'poll' | 'place' | 'contact' | 'later';
const TITLES: Record<Extra, string> = { poll: 'Send a poll', place: 'Send a place', contact: 'Send a contact', later: 'Send a text later' };
const need = (value: string, text: string) => {
  if (!value.trim()) throw new Refusal(400, 'EMPTY', text);
  return value.trim();
};
/** What a field for date and time wants, in the time of this browser. */
export const local = (at: number) => new Date(at - new Date(at).getTimezoneOffset() * 60_000).toISOString().slice(0, 16);

export const ExtraSheet = (p: { which: Extra; chat: string; onClose: () => void; sent: () => void }) => {
  const to = { device: id(), to: p.chat };
  const [options, setOptions] = createSignal(['', '']);
  const [many, setMany] = createSignal(false);
  let form!: HTMLDivElement;
  const value = (name: string) => form.querySelector<HTMLInputElement>(`[name=${name}]`)?.value ?? '';
  const send = async () => {
    if (p.which === 'poll') {
      const all = [
        ...new Set(
          options()
            .map((o) => o.trim())
            .filter(Boolean),
        ),
      ];
      const question = need(value('question'), 'Write the question first.');
      if (all.length < 2) throw new Refusal(400, 'EMPTY', 'A poll needs two different answers or more.');
      await ask('POST /devices/{device}/messages/poll', { ...to, question, options: all, choices: many() ? all.length : 1 });
    } else if (p.which === 'place') {
      // Both "-6.2, 106.8" and a link of a map have the two numbers in this order.
      const at = /(-?\d{1,2}\.\d+)[,\s/]+(-?\d{1,3}\.\d+)/.exec(value('at'));
      if (!at) throw new Refusal(400, 'EMPTY', 'Paste two numbers, such as -6.2088, 106.8456, or the link of a map.');
      await ask('POST /devices/{device}/messages/location', {
        ...to,
        latitude: Number(at[1]),
        longitude: Number(at[2]),
        name: value('name') || undefined,
        address: value('address') || undefined,
      });
    } else if (p.which === 'contact') {
      const phone = need(value('phone'), 'Write the number of the contact.').replace(/[^\d+]/g, '');
      await ask('POST /devices/{device}/messages/contacts', {
        ...to,
        contacts: [{ name: need(value('name'), 'Write the name of the contact.'), phone }],
      });
    } else {
      const at = Math.floor(new Date(value('at')).getTime() / 1000);
      if (!(at > Date.now() / 1000)) throw new Refusal(400, 'EMPTY', 'Choose a time that is still to come.');
      await ask('POST /devices/{device}/messages/text', { ...to, text: need(value('text'), 'Write the text first.'), send_at: at });
      tell('It goes out at that time.');
    }
    p.sent();
    p.onClose();
  };
  return (
    <Sheet
      title={TITLES[p.which]}
      onClose={p.onClose}
      foot={
        <Act class="go" icon="send" run={send}>
          {p.which === 'later' ? 'Plan it' : 'Send'}
        </Act>
      }
    >
      <div class="form" ref={form}>
        <Switch>
          <Match when={p.which === 'poll'}>
            <Field label="Question">
              <input class="in" name="question" maxlength="255" />
            </Field>
            <Field label="Answers" hint="Up to 12.">
              <Index each={options()}>
                {(o, n) => (
                  <input
                    class="in"
                    value={o()}
                    aria-label={`Answer ${n + 1}`}
                    maxlength="100"
                    onInput={(e) => {
                      const all = options().with(n, e.currentTarget.value);
                      setOptions(all.at(-1) && all.length < 12 ? [...all, ''] : all);
                    }}
                  />
                )}
              </Index>
            </Field>
            <Tick on={many()} set={setMany} label="People may choose more than one" />
          </Match>
          <Match when={p.which === 'place'}>
            <Field label="Where" hint="Two numbers, or the link of a map.">
              <input class="in num" name="at" placeholder="-6.2088, 106.8456" />
            </Field>
            <Field label="Name">
              <input class="in" name="name" />
            </Field>
            <Field label="Address">
              <input class="in" name="address" />
            </Field>
          </Match>
          <Match when={p.which === 'contact'}>
            <Field label="Name">
              <input class="in" name="name" autocomplete="off" />
            </Field>
            <Field label="Number">
              <input class="in num" name="phone" type="tel" autocomplete="off" />
            </Field>
          </Match>
          <Match when={p.which === 'later'}>
            <Field label="Text">
              <textarea class="in" name="text" rows="5" />
            </Field>
            <Field label="When" hint="In the time of this browser.">
              <input class="in num" name="at" type="datetime-local" min={local(Date.now())} value={local(Date.now() + 3_600_000)} />
            </Field>
          </Match>
        </Switch>
      </div>
    </Sheet>
  );
};
