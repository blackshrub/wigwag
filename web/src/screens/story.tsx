// What happened to one message, step by step, and what somebody can do now.
import { createEffect, createResource, createSignal, For, on, Show } from 'solid-js';
import { ask } from '../api';
import { keep } from '../drafts';
import { go, href } from '../route';
import { id, limited, may } from '../state';
import type { Delivery, Story } from '../types';
import { Icon } from '../ui/icons';
import { Act, copy, Mast, Note, tell, Waiting } from '../ui/parts';
import { clock, inText, lasts, moment, phone, said } from '../words';
import { ANSWER, about } from './deliveries';
import { NewMessage } from './new';

const gap = (ms: number) => (ms < 1000 ? `${ms} ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)} s` : lasts(ms / 1000));

/** One entry for each webhook, with what it was told, newest first. */
const byWebhook = (all: Delivery[]) => {
  const found = new Map<string, Delivery[]>();
  for (const d of all) found.set(`${d.webhook} ${d.url}`, [...(found.get(`${d.webhook} ${d.url}`) ?? []), d]);
  return [...found.values()];
};

export const StoryPanel = (p: {
  id: string;
  state?: string;
  name?: string;
  onClose: () => void;
  changed: () => void;
  /** Puts a text into the field of the open chat. Without it there is no chat beside this. */
  write?: (text: string) => void;
}) => {
  const [other, setOther] = createSignal(false);
  const [story, { refetch }] = createResource<Story, string>(
    () => p.id,
    (message) => ask('GET /devices/{device}/messages/{id}/story', { device: id(), id: message }),
  );
  createEffect(
    on(
      () => p.state,
      () => void refetch(),
      { defer: true },
    ),
  );
  const again = (chat: string, text: string) => {
    if (p.write) return p.write(text);
    keep(id(), chat, text);
    go(href('n', id(), 'inbox', chat));
  };
  /** Until when the number may not write to new people, if that is why this one failed. */
  const tight = (s: Story) => (s.message.error_code === 'WA_REACHOUT_TIMELOCK' ? limited() : undefined);
  const afterwards = async (chat: string, text: string, at: number) => {
    await ask('POST /devices/{device}/messages/text', { device: id(), to: chat, text, send_at: at }, { key: crypto.randomUUID?.() });
    tell(`It goes out ${inText(at)}. Until then it stands under Waiting in the outbox.`);
    p.changed();
  };
  const act = (word: 'approve' | 'cancel') => async () => {
    await ask(`POST /devices/{device}/messages/{id}/${word}` as 'POST /devices/{device}/messages/{id}/cancel', { device: id(), id: p.id });
    refetch();
    p.changed();
  };
  return (
    <>
      <aside class="story" aria-label="What happened to this message" onKeyDown={(e) => e.key === 'Escape' && p.onClose()}>
        <header>
          <h2>What happened</h2>
          <button type="button" class="icon" aria-label="Close" onClick={p.onClose}>
            <Icon name="x" />
          </button>
        </header>
        <Show when={story.error}>
          <Note kind="bad">{(story.error as Error).message}</Note>
        </Show>
        <Show
          when={!story.error && story.latest}
          fallback={
            <Show when={!story.error}>
              <Waiting rows={4} />
            </Show>
          }
        >
          {(s) => (
            <div class="body">
              <Note kind={s().message.state === 'failed' ? 'bad' : undefined} icon={s().message.state === 'failed' ? 'warn' : 'info'}>
                <b>What to do now.</b> {s().next}
                {tight(s()) ? ` It ends ${inText(tight(s())!)}.` : ''}
              </Note>
              <Show when={s().message.state === 'failed' && s().message.from_me}>
                <div class="row">
                  <Show when={may('send') && s().message.kind === 'text' && s().message.text}>
                    {(text) => (
                      <Show
                        when={s().message.error_code === 'NOT_ON_WHATSAPP'}
                        fallback={
                          <Show
                            when={tight(s())}
                            fallback={
                              <button type="button" class="btn go" onClick={() => again(s().message.chat, text())}>
                                <Icon name="edit" size={18} />
                                Write it again
                              </button>
                            }
                          >
                            {(until) => (
                              <Act class="go" icon="clock" run={() => afterwards(s().message.chat, text(), until() + 60)}>
                                Send it {inText(until() + 60)}
                              </Act>
                            )}
                          </Show>
                        }
                      >
                        <button type="button" class="btn go" onClick={() => setOther(true)}>
                          <Icon name="edit" size={18} />
                          Write to another number
                        </button>
                      </Show>
                    )}
                  </Show>
                  <Show when={!p.write}>
                    <a class="btn" href={href('n', id(), 'inbox', s().message.chat)}>
                      Open the chat
                    </a>
                  </Show>
                </div>
              </Show>
              <ol class="way">
                <For each={s().steps}>
                  {(step, n) => (
                    <li>
                      <Mast state={step.state} />
                      <b>{said(step.state)}</b>
                      <span class="quiet small num">{n() ? `after ${gap(step.after_ms)}` : moment(step.at)}</span>
                      <Show when={step.why}>
                        <p class="small">{step.why}</p>
                      </Show>
                    </li>
                  )}
                </For>
              </ol>
              <Show when={s().message.state === 'queued' && may('send')}>
                <div class="row">
                  <Act icon="x" class="no" run={act('cancel')}>
                    Do not send
                  </Act>
                </div>
              </Show>
              <h3>What your webhooks were told</h3>
              <Show when={s().webhooks.length} fallback={<p class="quiet small">No webhook asked to hear about this message.</p>}>
                <For each={byWebhook(s().webhooks)}>
                  {(all) => (
                    <section class="told">
                      <h4 class="cut mono" title={all[0].url}>
                        {all[0].url.replace(/^https?:\/\//, '')}
                      </h4>
                      <ul>
                        <For each={all}>
                          {(d) => {
                            const inside = () => (
                              <>
                                <span class="cut">{about(d) || <code>{d.event}</code>}</span>
                                <span class={`tag ${ANSWER[d.state]?.[1] ?? ''}`}>
                                  {ANSWER[d.state]?.[0] ?? d.state}
                                  {d.status ? `, ${d.status}` : ''}
                                </span>
                                <span class="quiet small num">
                                  {clock(d.created_at)}
                                  {d.attempts > 1 ? `, ${d.attempts} tries` : ''}
                                </span>
                                <Show when={d.state !== 'delivered' && d.error}>
                                  <span class="small bad">{d.error}</span>
                                </Show>
                              </>
                            );
                            return (
                              <li>
                                <Show when={may('admin') && d.webhook !== 'server'} fallback={<div>{inside()}</div>}>
                                  <a href={href('webhooks', d.webhook, 'all', String(d.id))}>{inside()}</a>
                                </Show>
                              </li>
                            );
                          }}
                        </For>
                      </ul>
                    </section>
                  )}
                </For>
              </Show>
              <dl class="facts">
                <div>
                  <dt>To</dt>
                  <dd class="num">
                    {p.name ? `${p.name}, ` : ''}
                    {phone(s().message.chat)}
                  </dd>
                </div>
                <Show when={s().message.error_code}>
                  <div>
                    <dt>Code</dt>
                    <dd>
                      <code>{s().message.error_code}</code>
                    </dd>
                  </div>
                </Show>
                <div>
                  <dt>Id</dt>
                  <dd>
                    <button type="button" class="mono" onClick={() => copy(p.id)} title="Copy">
                      {p.id}
                    </button>
                  </dd>
                </div>
              </dl>
            </div>
          )}
        </Show>
      </aside>
      <Show when={other()}>
        <NewMessage text={story.latest?.message.text ?? ''} onClose={() => setOther(false)} />
      </Show>
    </>
  );
};
