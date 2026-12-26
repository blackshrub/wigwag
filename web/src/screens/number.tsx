// One number: how it is doing, and what can be done about it.
import { Show } from 'solid-js';
import { ask } from '../api';
import { go, href } from '../route';
import { device, may, readDevices } from '../state';
import { Act, copy, Empty, Head, sure, tell } from '../ui/parts';
import { nameOf } from '../ui/shell';
import { many, moment, phone } from '../words';
import { Chatwoot } from './chatwoot';
import { Health } from './health';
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
        const { todo } = await ask('POST /devices/{device}/logout', { device: d.id });
        await readDevices();
        tell(todo ? `Logged out here, but the phone still lists it. ${todo}` : 'Logged out.');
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
        const { todo } = await ask('DELETE /devices/{device}', { device: d.id });
        await readDevices();
        go(href(), true);
        tell(todo ? `Removed here, but the phone still lists it. ${todo}` : 'Removed.');
      };
      return (
        <div class="page narrow">
          <Head title={nameOf(d)} about={d.jid ? phone(d.jid) : 'Not linked yet'} />
          <Show when={may('read')}>
            <Health device={d.id} linked={!!d.jid} />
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
                <Act icon="again" run={async () => (await ask('POST /devices/{device}/reconnect', { device: d.id }), tell('Connecting.'))}>
                  {d.state === 'stopped' ? 'Start' : 'Connect again'}
                </Act>
                <Show when={d.state !== 'stopped'}>
                  <Act
                    icon="stop"
                    run={async () => (await ask('POST /devices/{device}/stop', { device: d.id }), tell('Stopped. Messages wait here.'))}
                  >
                    Stop
                  </Act>
                </Show>
                <Act icon="out" class="no" run={leave}>
                  Log out
                </Act>
              </Show>
              <Act icon="trash" class="no" run={remove}>
                Remove
              </Act>
            </div>
          </Show>
          <Show when={may('read')}>
            <Settings device={d.id} may={may('manage')} />
          </Show>
          <Show when={d.jid && may('admin')}>
            <Chatwoot device={d.id} />
          </Show>
        </div>
      );
    }}
  </Show>
);
