// One number: how it is doing, and what can be done about it.
import { Show } from 'solid-js';
import { ask } from '../api';
import { go, href } from '../route';
import { device, may, readDevices } from '../state';
import { Act, copy, Empty, Head, Note, sure, tell } from '../ui/parts';
import { doing, nameOf } from '../ui/shell';
import { many, moment, phone } from '../words';
import { Settings } from './settings';

export const NumberScreen = () => (
  <Show
    when={device()}
    keyed
    fallback={
      <Empty icon="number" title="No number is linked yet">
        <p>Link the phone number that sends and receives. It takes about a minute.</p>
        <Show when={may('session')}>
          <a class="btn go" href={href('link')}>
            Link a number
          </a>
        </Show>
      </Empty>
    }
  >
    {(d) => {
      const leave = async () => {
        if (
          !(await sure(
            `Log out ${nameOf(d)}?`,
            'Chats stay here. To use the number again, somebody has to scan a new code with the phone.',
            'Log out',
          ))
        )
          return;
        await ask('POST /devices/{device}/logout', { device: d.id });
        await readDevices();
        tell('Logged out.');
      };
      const remove = async () => {
        if (
          !(await sure(
            `Remove ${nameOf(d)}?`,
            'Its chats, messages, schedules and blasts are deleted from this gateway. This cannot be undone. The chats on the phone stay.',
            'Remove for good',
          ))
        )
          return;
        await ask('DELETE /devices/{device}', { device: d.id });
        await readDevices();
        go(href(), true);
        tell('Removed.');
      };
      return (
        <div class="page narrow">
          <Head title={nameOf(d)} about={d.jid ? phone(d.jid) : 'Not linked yet'} />
          <Show
            when={doing(d).kind === 'good'}
            fallback={
              <Note kind={doing(d).kind === 'bad' ? 'bad' : 'ask'}>
                <b>{doing(d).text}.</b>{' '}
                <Show
                  when={d.restricted_until}
                  fallback={d.jid ? 'Messages wait here and go out when the number is back.' : 'Scan the code with the phone to begin.'}
                >
                  WhatsApp stopped this number from writing to new people. Chats that exist go on as usual, and blasts wait until it ends.
                </Show>
              </Note>
            }
          >
            <Note kind="good">
              <b>Connected.</b> Messages go out and come in.
            </Note>
          </Show>
          <dl class="facts">
            <div>
              <dt>Name in the API</dt>
              <dd>
                <button type="button" class="mono" onClick={() => copy(d.id)} title="Copy">
                  {d.id}
                </button>
              </dd>
            </div>
            <div>
              <dt>Kind</dt>
              <dd>{d.is_business ? 'WhatsApp Business' : 'WhatsApp'}</dd>
            </div>
            <div>
              <dt>Added</dt>
              <dd>{moment(d.created_at)}</dd>
            </div>
            <div>
              <dt>Still to send</dt>
              <dd>{d.waiting ? many(d.waiting, 'message') : 'Nothing'}</dd>
            </div>
          </dl>
          <Show when={may('session')}>
            <div class="row">
              <Show
                when={d.jid}
                fallback={
                  <a class="btn go" href={href('link', d.id)}>
                    Show the code
                  </a>
                }
              >
                <Act
                  icon="again"
                  run={async () => (await ask('POST /devices/{device}/reconnect', { device: d.id }), tell('Connecting again.'))}
                >
                  Connect again
                </Act>
                <Act icon="out" class="no" run={leave}>
                  Log out
                </Act>
              </Show>
              <Act icon="trash" class="no" run={remove}>
                Remove
              </Act>
            </div>
          </Show>
          <Show when={d.jid && may('read')}>
            <Settings device={d.id} may={may('manage')} />
          </Show>
        </div>
      );
    }}
  </Show>
);
