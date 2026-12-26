// Writing to somebody who is not in the list. The number is checked before anything is sent.
import { createSignal, For, onMount, Show } from 'solid-js';
import { ask, miss } from '../api';
import { go, href } from '../route';
import { id, me } from '../state';
import type { Checked2 } from '../types';
import { Act, Field, Note, Sheet } from '../ui/parts';
import { phone } from '../words';

export const NewMessage = (p: { text?: string; onClose: () => void }) => {
  const [who, setWho] = createSignal<Checked2>();
  const [wrong, setWrong] = createSignal('');
  const [text, setText] = createSignal(p.text ?? '');
  let number!: HTMLInputElement;
  onMount(() => number.focus());
  const digits = () => number.value.replace(/\D/g, '');
  const check = async () => {
    setWho(undefined);
    setWrong('');
    if (!digits()) return;
    if (digits().length < 7 || digits().startsWith('0'))
      return setWrong('Write the number with its country code, for example 62 812 3456 7890.');
    const [found] = await ask('POST /devices/{device}/contacts/check', { device: id(), phones: [digits()] }).catch(() => []);
    if (!found) return;
    if (found.on_whatsapp) setWho(found);
    else setWrong('This number is not on WhatsApp.');
  };
  const send = async () => {
    if (!digits()) {
      setWrong('Write a number first.');
      return number.focus();
    }
    if (!who()) await check();
    if (wrong()) return;
    if (!text().trim()) throw miss('text', 'Write a message first.');
    const sent = await ask(
      'POST /devices/{device}/messages/text',
      { device: id(), to: digits(), text: text(), any_hour: true },
      { key: crypto.randomUUID?.() },
    );
    p.onClose();
    go(href('n', id(), 'inbox', sent.chat));
  };
  return (
    <Sheet
      title="New message"
      onClose={p.onClose}
      foot={
        <Act class="go" icon="send" run={send}>
          Send
        </Act>
      }
    >
      <div class="form">
        <Field
          label="Number"
          wrong={wrong()}
          hint={
            who() ? (
              <span class="good">On WhatsApp{who()?.business_name ? `, as ${who()?.business_name}` : ''}.</span>
            ) : (
              'With its country code.'
            )
          }
        >
          <input
            class="in num"
            ref={number}
            type="tel"
            inputmode="tel"
            placeholder="62 812 3456 7890"
            onChange={check}
            onInput={() => (setWrong(''), setWho(undefined))}
          />
        </Field>
        <Show when={me()?.demo}>
          {(people) => (
            <ul class="people">
              <For each={people()}>
                {(one) => (
                  <li>
                    <button type="button" onClick={() => ((number.value = phone(one.phone)), check())}>
                      <b class="num">{phone(one.phone)}</b>
                      <span class="quiet small">{one.about}</span>
                    </button>
                  </li>
                )}
              </For>
            </ul>
          )}
        </Show>
        <Field label="Message">
          <textarea class="in" name="text" rows="5" dir="auto" value={text()} onInput={(e) => setText(e.currentTarget.value)} />
        </Field>
        <Note>Write to people who expect you. Many messages to strangers is the most common reason why WhatsApp restricts a number.</Note>
      </div>
    </Sheet>
  );
};
