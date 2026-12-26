// The messages that did not go out. The menu counts those nobody has looked at yet.
import { createEffect, createSignal, on, onCleanup } from 'solid-js';
import { ask } from './api';
import { listen, onReturn, soon } from './live';
import { id, may } from './state';

const none = { all: 0, fresh: 0 };
const [failures, setFailures] = createSignal(none);

export { failures };

const looked = () => `wigwag.looked.${id()}`;
/** Somebody decided that these are not sent, so nobody has to be told. */
const wanted = ['CANCELLED', 'REFUSED'];

export const followFailures = () => {
  const read = async () => {
    const device = id();
    if (!device || !may('read')) return setFailures(none);
    const found = await ask('GET /devices/{device}/messages', { device, state: 'failed', count: true, limit: 100 }, { quiet: true });
    if (device !== id()) return;
    const since = Number(localStorage.getItem(looked()) ?? 0);
    const fresh = found.messages.filter((m) => m.updated_at > since && !wanted.includes(m.error_code ?? '')).length;
    setFailures({ all: found.total ?? 0, fresh });
  };
  const refresh = soon(read, 1000);
  createEffect(on(id, () => (setFailures(none), refresh())));
  onCleanup(listen((e) => e.device === id() && (e.event === 'message.failed' || e.data.state === 'failed') && refresh()));
  onCleanup(onReturn(refresh));
};
/** Somebody has the list of failures in front of them. */
export const look = () => {
  localStorage.setItem(looked(), String(Math.floor(Date.now() / 1000)));
  setFailures((f) => ({ ...f, fresh: 0 }));
};
