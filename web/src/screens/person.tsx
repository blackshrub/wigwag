// Who the other side is, and what your people should know about them.
import { createResource, For, Show } from 'solid-js';
import { ask } from '../api';
import { id, may } from '../state';
import type { Chat } from '../types';
import { Act, copy, Face, Field, Sheet, sure, tell, wrong } from '../ui/parts';
import { isGroup, many, phone, titleOf } from '../words';

export const Person = (p: { chat: Chat; onClose: () => void }) => {
  const at = { device: id(), contact: p.chat.id };
  const group = isGroup(p.chat.id);
  const [who, { refetch }] = createResource(
    () => (group ? undefined : p.chat.id),
    () => ask('GET /devices/{device}/contacts/{contact}', at).catch(() => undefined),
  );
  const [team] = createResource(
    () => (group ? p.chat.id : undefined),
    (it) => ask('GET /devices/{device}/groups/{group}', { device: id(), group: it }).catch(() => undefined),
  );
  const [out, outs] = createResource(
    () => (group ? undefined : p.chat.id),
    async (it) =>
      (await ask('GET /devices/{device}/opt-outs', { device: id() }, { quiet: true }).catch(() => [])).some((o) => o.chat === it),
  );
  let note!: HTMLTextAreaElement;
  let name!: HTMLInputElement;
  const block = async () => {
    if (!(await sure(`Block ${titleOf(p.chat)}?`, 'They can no longer write to this number or call it.', 'Block'))) return;
    await ask('POST /devices/{device}/contacts/{contact}/block', at);
    tell('Blocked.', {
      act: {
        word: 'Undo',
        run: () => ask('DELETE /devices/{device}/contacts/{contact}/block', at).then(() => tell('No longer blocked.'), wrong),
      },
    });
  };
  return (
    <Sheet title={group ? 'About this group' : 'About this person'} onClose={p.onClose}>
      <div class="form">
        <div class="row">
          <Face id={p.chat.id} name={p.chat.name} group={group} />
          <span class="names">
            <b dir="auto">{titleOf(p.chat)}</b>
            <button type="button" class="quiet small num" onClick={() => copy(group ? p.chat.id : p.chat.id.split('@')[0])} title="Copy">
              {group ? p.chat.id : phone(p.chat.id)}
            </button>
          </span>
        </div>
        <Show when={!group && who()} keyed>
          {(c) => (
            <Show when={may('manage') || may('send')} fallback={<p>{c.note}</p>}>
              <Field label="Name" hint="Saved in the contacts of this number.">
                <input class="in" ref={name} value={c.saved_name ?? c.name ?? ''} />
              </Field>
              <Field label="Note" hint="Only people who use this dashboard see it.">
                <textarea class="in" ref={note}>
                  {c.note ?? ''}
                </textarea>
              </Field>
              <div class="row">
                <Act
                  class="go"
                  run={async () => {
                    if (name.value.trim() && name.value.trim() !== (c.saved_name ?? c.name ?? ''))
                      await ask('PUT /devices/{device}/contacts/{contact}', { ...at, name: name.value.trim() });
                    if (note.value !== (c.note ?? ''))
                      await ask('PUT /devices/{device}/contacts/{contact}/note', { ...at, note: note.value });
                    await refetch();
                    tell('Saved.');
                  }}
                >
                  Save
                </Act>
              </div>
              <div class="switches">
                <label class="switch">
                  <span>
                    <b>Leave out of blasts</b>
                    <br />
                    <span class="quiet small">They asked for no more news. You can still answer them here.</span>
                  </span>
                  <input
                    type="checkbox"
                    role="switch"
                    aria-checked={!!out()}
                    checked={!!out()}
                    onChange={(e) =>
                      ask(
                        `${e.currentTarget.checked ? 'PUT' : 'DELETE'} /devices/{device}/opt-outs/{contact}` as 'PUT /devices/{device}/opt-outs/{contact}',
                        at,
                      ).then(() => (outs.refetch(), tell('Saved.')), wrong)
                    }
                  />
                </label>
              </div>
              <div class="row">
                <Act icon="block" class="no" run={block}>
                  Block
                </Act>
              </div>
            </Show>
          )}
        </Show>
        <Show when={team()}>
          {(g) => (
            <>
              <h3>{many(g().participant_count ?? g().participants?.length ?? 0, 'person', 'people')}</h3>
              <ul class="people">
                <For each={g().participants}>
                  {(one) => (
                    <li>
                      <span class="num">{phone(one.phone ?? one.id)}</span>
                      <Show when={one.role && one.role !== 'member'}>
                        <span class="tag">{one.role}</span>
                      </Show>
                    </li>
                  )}
                </For>
              </ul>
            </>
          )}
        </Show>
      </div>
    </Sheet>
  );
};
