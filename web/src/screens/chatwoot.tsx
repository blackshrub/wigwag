// The inbox of Chatwoot that a number answers from.
import { createResource, createSignal, onCleanup, Show } from 'solid-js';
import { ask, miss, root } from '../api';
import type { Connection } from '../types';
import { Act, Field, Note, Sheet, Switch, sure, Tick, tell, wrong } from '../ui/parts';
import { many, moment } from '../words';

/** Where Chatwoot finds this gateway: the address in front of /v1/. */
const here = () => root.replace(/\/v1\/$/, '');
/** An address that only this computer knows. */
const inside = (url: string) => /^https?:\/\/(localhost|127\.|\[::1\])/.test(url);

const Connect = (p: { device: string; onClose: () => void; done: (c: Connection) => void }) => {
  let form!: HTMLDivElement;
  const value = (name: string) => form.querySelector<HTMLInputElement>(`[name=${name}]`)?.value.trim() ?? '';
  const [groups, setGroups] = createSignal(true);
  const save = async () => {
    // Copied from the address bar, it also says which account it is.
    const [, url, account] = value('url').match(/^(https?:\/\/[^\s]+?)\/?(?:\/app\/accounts\/(\d+).*)?$/) ?? [];
    if (!url) throw miss('url', 'Write the whole address, with https:// at the front.');
    const account_id = Number(value('account_id') || account);
    if (!account_id) throw miss('account_id', 'The number after /accounts/ in the address of Chatwoot.');
    if (!value('token')) throw miss('token', 'Chatwoot shows it under Profile settings, at the bottom.');
    const kept = await ask('PATCH /devices/{device}/chatwoot', {
      device: p.device,
      url,
      account_id,
      token: value('token'),
      gateway: value('gateway'),
      inbox_name: value('inbox_name') || undefined,
      skip_groups: !groups(),
    });
    p.onClose();
    p.done(kept);
  };
  return (
    <Sheet
      title="Connect Chatwoot"
      onClose={p.onClose}
      foot={
        <Act class="go" run={save}>
          Connect
        </Act>
      }
    >
      <div class="form" ref={form}>
        <Field label="Address of Chatwoot" hint="You can copy it from your browser while Chatwoot is open.">
          <input class="in" name="url" type="url" placeholder="https://chat.example.com/app/accounts/1" />
        </Field>
        <Field label="Account number" hint="Only needed when the address above does not show it.">
          <input class="in num" name="account_id" inputmode="numeric" />
        </Field>
        <Field label="Access token" hint="Of an administrator. Chatwoot shows it under Profile settings, at the bottom.">
          <input class="in mono" name="token" type="password" autocomplete="off" />
        </Field>
        <Field label="Name of the new inbox" hint="Your agents see it in Chatwoot.">
          <input class="in" name="inbox_name" placeholder="WhatsApp" />
        </Field>
        <Field
          label="Address of this gateway"
          hint={
            inside(here())
              ? 'Chatwoot sends the answers of your agents here. It cannot reach this address from another computer.'
              : 'Chatwoot sends the answers of your agents here.'
          }
        >
          <input class="in" name="gateway" type="url" value={here()} />
        </Field>
        <Tick on={groups()} set={setGroups} label="Also bring groups" hint="Each group becomes one conversation." />
      </div>
    </Sheet>
  );
};

export const Chatwoot = (p: { device: string }) => {
  const [open, setOpen] = createSignal(false);
  // The list and not the one connection: a number without Chatwoot is no error.
  const [now, { mutate, refetch }] = createResource(
    () => p.device,
    async (device) => (await ask('GET /chatwoot', {}, { quiet: true })).find((c) => c.device === device) ?? null,
  );
  const [past, more] = createResource(
    () => !!now() && p.device,
    (device) => ask('GET /devices/{device}/chatwoot/history', { device }, { quiet: true }),
  );
  const look = setInterval(() => past()?.state === 'running' && more.refetch(), 2000);
  onCleanup(() => clearInterval(look));
  const save = (change: Partial<Connection>) =>
    ask('PATCH /devices/{device}/chatwoot', { device: p.device, ...change } as never).then(
      (c) => (mutate(c), tell('Saved.')),
      (e) => (wrong(e), mutate({ ...now()! })),
    );
  const leave = async () => {
    const text =
      'New messages no longer go to Chatwoot, and answers from there are not sent. The inbox and its conversations stay in Chatwoot.';
    if (!(await sure('Disconnect Chatwoot?', text, 'Disconnect'))) return;
    await ask('DELETE /devices/{device}/chatwoot', { device: p.device });
    mutate(null);
    tell('Disconnected.');
  };
  const bring = async () => {
    more.mutate(
      await ask('POST /devices/{device}/chatwoot/history', {
        device: p.device,
        days: 7,
        timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      }),
    );
  };
  const inbox = (c: Connection) => `${c.url}/app/accounts/${c.account_id}/inbox/${c.inbox_id}`;
  return (
    <Show when={now.state === 'ready' || now()}>
      <section class="settings">
        <h2>Chatwoot</h2>
        <Show
          when={now()}
          fallback={
            <>
              <p class="quiet">Your team answers this number from an inbox in Chatwoot. The inbox is made for you.</p>
              <div class="row">
                <button type="button" class="btn" onClick={() => setOpen(true)}>
                  Connect Chatwoot
                </button>
              </div>
            </>
          }
        >
          {(c) => (
            <>
              <Show
                when={c().last?.error}
                fallback={
                  <Note kind={c().paused ? 'ask' : 'good'}>
                    <b>{c().paused ? 'Paused.' : `Connected to inbox ${c().inbox_id}.`}</b>{' '}
                    <a href={inbox(c())} target="_blank" rel="noreferrer">
                      Open it in Chatwoot
                    </a>
                  </Note>
                }
              >
                <Note kind="bad">
                  <b>The newest message did not reach Chatwoot.</b> {c().last!.error}
                </Note>
              </Show>
              <Show
                when={!c().from_environment}
                fallback={<p class="quiet">This connection comes from the settings of the server. Change it there.</p>}
              >
                <Switch label="Send messages to Chatwoot" on={!c().paused} set={(on) => save({ paused: !on })} />
                <Switch label="Also bring groups" on={!c().skip_groups} set={(on) => save({ skip_groups: !on })} />
                <Switch label="Write the name of the agent above each answer" on={!!c().sign} set={(on) => save({ sign: on })} />
                <Switch
                  label="Start a new conversation after one is resolved"
                  hint="Otherwise the old one opens again."
                  on={!!c().new_conversation}
                  set={(on) => save({ new_conversation: on })}
                />
                <Switch
                  label="Also show what your programs send"
                  hint="Each person they write to gets a conversation in Chatwoot."
                  on={!!c().api_messages}
                  set={(on) => save({ api_messages: on })}
                />
                <Switch
                  label="Keep what you write on the phone as a private note"
                  hint="Without this it stands in Chatwoot as an answer."
                  on={!!c().phone_as_note}
                  set={(on) => save({ phone_as_note: on })}
                />
                <Switch
                  label="Mark the chat as read on WhatsApp when an agent answers"
                  on={!c().keep_unread}
                  set={(on) => save({ keep_unread: !on })}
                />
                <Switch
                  label="Give agents a link to link the number again"
                  hint="When WhatsApp has ended the link, the first agent who answers finds one in a private note. Everybody who reads the note can use it, once."
                  on={!!c().link_page}
                  set={(on) => save({ link_page: on })}
                />
                <Switch label="Send links with a preview" on={!c().no_previews} set={(on) => save({ no_previews: !on })} />
              </Show>
              <Show when={past()?.state !== 'idle' && past()}>
                {(h) => (
                  <p class="quiet" role="status">
                    {h().state === 'running'
                      ? `Bringing messages: ${h().messages_done} of ${h().messages}.`
                      : h().state === 'failed'
                        ? `Bringing messages stopped. ${h().error ?? ''}`
                        : `${many(h().messages_done, 'message')} brought over${h().ended_at ? `, ${moment(h().ended_at!)}` : ''}.`}
                  </p>
                )}
              </Show>
              <div class="row">
                <Act icon="again" run={bring} disabled={c().paused || past()?.state === 'running'}>
                  Bring the last 7 days
                </Act>
                <Show when={!c().from_environment}>
                  <Act class="no" run={leave}>
                    Disconnect
                  </Act>
                </Show>
              </div>
            </>
          )}
        </Show>
        <Show when={open()}>
          <Connect
            device={p.device}
            onClose={() => setOpen(false)}
            done={(c) => (mutate(c), refetch(), tell('Connected. New messages now show up in Chatwoot.'))}
          />
        </Show>
      </section>
    </Show>
  );
};
