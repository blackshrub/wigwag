// How one number is doing, fact by fact, and a test that sends a message to the number itself.
import { For, Show } from 'solid-js';
import { ask } from '../api';
import { may } from '../state';
import type { Fact } from '../types';
import { Icon } from '../ui/icons';
import { Act, Note, tell } from '../ui/parts';
import { reading } from '../ui/reading';
import { inText } from '../words';

const TITLES: Record<string, string> = {
  connection: 'Connection',
  restriction: 'Restriction',
  queue: 'Waiting to go out',
  messages: 'Last 24 hours',
  new_chats: 'New people',
  whatsapp_limit: 'WhatsApp’s limit',
  answers: 'Answers',
  self_test: 'Test',
  webhooks: 'Webhooks',
};
const LOOK = { good: 'good', attention: 'ask', stopped: 'bad' } as const;

export const Health = (p: { device: string; linked: boolean }) => {
  const list = reading<Fact & { state: keyof typeof LOOK }>(
    async () => {
      const found = await ask('GET /devices/{device}/health', { device: p.device }, { quiet: true });
      return found.facts as (Fact & { state: keyof typeof LOOK })[];
    },
    () => p.device,
    (e) => e.device === p.device && (e.event.startsWith('device.') || e.event === 'message.failed'),
    'about',
  );
  /** The fact that decides comes first, in words somebody can act on. */
  const worst = () => list.all.find((f) => f.state === 'stopped') ?? list.all.find((f) => f.state === 'attention');
  const says = (f: Fact) => {
    if (!f.at) return f.text;
    if (f.about === 'restriction') return `${f.text} It ends ${inText(f.at)}.`;
    return f.about === 'whatsapp_limit' ? `${f.text} They renew ${inText(f.at)}.` : f.text;
  };
  const test = async () => {
    const said = await ask('POST /devices/{device}/test', { device: p.device });
    if (said.ok) tell(`WhatsApp took the message in ${said.took_ms} ms.`);
    else tell(said.error ?? 'WhatsApp gave no answer.', { bad: true });
    await list.read();
  };
  return (
    <Show when={list.all.length}>
      <Note kind={worst() ? LOOK[worst()!.state] : 'good'}>
        <b>{worst() ? says(worst()!) : 'Everything works.'}</b> {worst() ? worst()!.next : 'Messages go out and come in.'}
      </Note>
      <ul class="health">
        <For each={list.all.filter((f) => f !== worst())}>
          {(f) => (
            <li>
              <span class={LOOK[f.state]}>
                <Icon name={f.state === 'good' ? 'check' : 'warn'} size={18} />
              </span>
              <b>{TITLES[f.about] ?? f.about}</b>
              <div>
                <p>{says(f)}</p>
                <Show when={f.next}>
                  <p class="quiet small">{f.next}</p>
                </Show>
              </div>
            </li>
          )}
        </For>
      </ul>
      <Show when={p.linked && may('session')}>
        <div class="row">
          <Act icon="send" run={test}>
            Test this number
          </Act>
          <span class="quiet small">Sends a message to the number itself and deletes it again.</span>
        </div>
      </Show>
    </Show>
  );
};
