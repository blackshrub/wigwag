// What happened to one message, step by step, and what somebody can do now.
import { createEffect, createResource, For, on, Show } from 'solid-js';
import { ask } from '../api';
import { id, may } from '../state';
import type { Story } from '../types';
import { Icon } from '../ui/icons';
import { Act, copy, Mast, Note, Waiting } from '../ui/parts';
import { clock, lasts, moment, phone, said } from '../words';

const gap = (ms: number) => (ms < 1000 ? `${ms} ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)} s` : lasts(ms / 1000));

export const StoryPanel = (p: { id: string; state?: string; onClose: () => void; changed: () => void }) => {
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
  const act = (word: 'approve' | 'cancel') => async () => {
    await ask(`POST /devices/{device}/messages/{id}/${word}` as 'POST /devices/{device}/messages/{id}/cancel', { device: id(), id: p.id });
    refetch();
    p.changed();
  };
  return (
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
            </Note>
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
              <ul class="told">
                <For each={s().webhooks}>
                  {(d) => (
                    <li>
                      <code>{d.event}</code>
                      <span class={d.state === 'delivered' ? 'tag good' : d.state === 'failed' ? 'tag bad' : 'tag ask'}>
                        {d.state === 'delivered'
                          ? `Got it, ${d.status}`
                          : d.state === 'failed'
                            ? `Failed${d.status ? `, ${d.status}` : ''}`
                            : 'Tries again'}
                      </span>
                      <span class="quiet small num">
                        {clock(d.created_at)}
                        {d.attempts > 1 ? `, ${d.attempts} tries` : ''}
                      </span>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
            <dl class="facts">
              <div>
                <dt>To</dt>
                <dd class="num">{phone(s().message.chat)}</dd>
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
  );
};
