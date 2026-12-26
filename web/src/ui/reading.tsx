// Something read from the gateway that stays true while it is on the screen.
import { createEffect, createSignal, type JSX, on, onCleanup, Show } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import { type Happened, listen, onReturn, soon } from '../live';
import { Act, Empty, Waiting } from './parts';

export function reading<T extends object>(ask: () => Promise<T[]>, by: () => unknown, when?: (e: Happened) => boolean, key = 'id') {
  const [all, setAll] = createStore<T[]>([]);
  const [state, setState] = createSignal<'waiting' | 'here' | string>('waiting');
  let turn = 0;
  const read = async () => {
    const mine = ++turn;
    try {
      const found = await ask();
      if (mine !== turn) return;
      setAll(reconcile(found, { key }));
      setState('here');
    } catch (e) {
      if (mine === turn) setState(`!${(e as Error).message}`);
    }
  };
  createEffect(on(by, () => (setState('waiting'), void read())));
  const refresh = soon(read, 400);
  if (when) onCleanup(listen((e) => when(e) && refresh()));
  onCleanup(onReturn(refresh));
  return { all, state, read, setAll };
}

/** Waiting, wrong, empty or here: the four faces of a list. */
export const Listing = (p: {
  of: { all: unknown[]; state: () => string; read: () => unknown };
  empty: JSX.Element;
  children: JSX.Element;
  high?: number;
}) => (
  <Show when={p.of.state() !== 'waiting' || p.of.all.length} fallback={<Waiting rows={5} high={p.high} />}>
    <Show
      when={!p.of.state().startsWith('!')}
      fallback={
        <Empty icon="warn" title="This could not be read">
          <p>{p.of.state().slice(1)}</p>
          <Act run={p.of.read} icon="again">
            Try again
          </Act>
        </Empty>
      }
    >
      <Show when={p.of.all.length} fallback={p.empty}>
        {p.children}
      </Show>
    </Show>
  </Show>
);
