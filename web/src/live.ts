// What happens on the gateway while the dashboard is open. After a lost connection it goes on where it stopped.
import { createSignal } from 'solid-js';
import { root } from './api';

export type Happened = { id: number | null; event: string; device: string; at: number; ids?: string[]; data: Record<string, unknown> };
type Listener = (e: Happened) => void;
const listeners = new Set<Listener>();
/** Called when events may have been missed for good, so that a screen reads its list again. */
const returned = new Set<() => void>();
const [connected, setConnected] = createSignal(true);

export { connected };

const NAMES = [
  'message',
  'message.state',
  'message.ack',
  'message.failed',
  'message.reaction',
  'message.revoked',
  'message.unreadable',
  'message.edited',
  'message.deleted',
  'message.needs_approval',
  'message.poll_vote',
  'device.connected',
  'device.disconnected',
  'device.logged_out',
  'device.link_failed',
  'device.outdated',
  'device.passkey',
  'device.qr',
  'device.qr_expired',
  'device.reachout_timelock',
  'device.self_test',
  'device.temporary_ban',
  'blast.completed',
  'blast.paused',
  'call.offer',
  'call.accept',
  'call.connected',
  'call.ended',
  'call.recording',
  'call.reject',
  'call.terminate',
  'contact.opted_in',
  'contact.opted_out',
];
let source: EventSource | undefined;
let last: string | undefined;
let again: ReturnType<typeof setTimeout> | undefined;
let waits = 1000;

export function follow() {
  clearTimeout(again);
  source?.close();
  source = new EventSource(`${root}events${last ? `?after=${last}` : ''}`);
  source.onopen = () => {
    if (!connected()) for (const f of returned) f();
    setConnected(true);
    waits = 1000;
  };
  source.onerror = () => {
    // The browser would try again by itself, but gives up for good after some answers of a proxy.
    source?.close();
    setConnected(false);
    again = setTimeout(follow, waits);
    waits = Math.min(waits * 2, 15_000);
  };
  const tell = (e: MessageEvent) => {
    if (e.lastEventId) last = e.lastEventId;
    const happened = JSON.parse(e.data) as Happened;
    for (const f of listeners) f(happened);
  };
  for (const name of NAMES) source.addEventListener(name, tell);
}
export function stop() {
  clearTimeout(again);
  source?.close();
  source = undefined;
}
// A browser opens six connections to one address. A tab nobody looks at gives its own back after a minute.
let hidden: ReturnType<typeof setTimeout> | undefined;
let asleep = false;
const sleep = () => {
  if (!source) return;
  stop();
  asleep = true;
};
document.addEventListener('visibilitychange', () => {
  clearTimeout(hidden);
  if (document.hidden) hidden = setTimeout(sleep, 60_000);
  else if (asleep) {
    asleep = false;
    follow();
  }
});

export const listen = (f: Listener) => {
  listeners.add(f);
  return () => listeners.delete(f);
};
export const onReturn = (f: () => void) => {
  returned.add(f);
  return () => returned.delete(f);
};

/** At most one run at a time, and one more after it when something happened meanwhile. */
export const soon = (run: () => Promise<unknown>, rest = 250) => {
  let state: 'idle' | 'busy' | 'again' = 'idle';
  const start = async () => {
    if (state !== 'idle') {
      state = 'again';
      return;
    }
    state = 'busy';
    await run().catch(() => {});
    setTimeout(() => {
      const more = state === 'again';
      state = 'idle';
      if (more) start();
    }, rest);
  };
  return start;
};
