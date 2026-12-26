// Who is signed in, which numbers there are, and which one is chosen.
import { createMemo, createSignal } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import { ask, raw, setSignedOut } from './api';
import { forget } from './drafts';
import { follow, listen, onReturn, stop } from './live';
import { parts } from './route';
import type { Device, Scope } from './types';

export type Me = {
  name: string;
  permissions: Scope[];
  all_devices: boolean;
  limited: boolean;
  version: string;
  demo: { phone: string; about: string }[] | null;
  devices: Device[];
};
const [me, setMe] = createSignal<Me | null | undefined>();
const [devices, setDevices] = createStore<Device[]>([]);

export { devices, me };

const enter = (who: Me) => {
  setDevices(reconcile(who.devices, { key: 'id' }));
  setMe(who);
  setSignedOut(false);
  follow();
};

/** The first question of the page. Nothing means that somebody has to sign in. */
export async function begin(early: Promise<Response | null> | undefined) {
  const code = location.hash.match(/^#start=(\w+)/)?.[1];
  if (code) {
    history.replaceState(null, '', location.pathname);
    return signIn({ code });
  }
  const answer = await early;
  if (!answer) throw new Error('The gateway does not answer.');
  if (answer.ok) enter(await answer.json());
  else setMe(null);
}
export async function signIn(wish: { key?: string; code?: string }) {
  try {
    enter(await (await raw('POST', '/session', wish, { quiet: true })).json());
  } catch (e) {
    setMe(null);
    throw e;
  }
}
export async function signOut() {
  stop();
  await raw('DELETE', '/session', undefined, { quiet: true }).catch(() => {});
  forget();
  setMe(null);
}

export async function readDevices() {
  setDevices(reconcile(await ask('GET /devices', {}, { quiet: true }), { key: 'id' }));
}
listen((e) => {
  if (e.event.startsWith('device.') && !e.event.startsWith('device.qr')) readDevices().catch(() => {});
});
onReturn(() => readDevices().catch(() => {}));

export const may = (scope: Scope) => me()?.permissions.includes(scope) ?? false;
/** The number in the address, or the one used last, or the first. */
export const device = createMemo(() => {
  const named = parts()[0] === 'n' ? parts()[1] : (localStorage.getItem('wigwag.number') ?? undefined);
  const found = devices.find((d) => d.id === named) ?? devices[0];
  if (found && parts()[0] === 'n') localStorage.setItem('wigwag.number', found.id);
  return found as Device | undefined;
});
export const id = () => device()?.id ?? '';

const [minute, setMinute] = createSignal(Date.now());
setInterval(() => setMinute(Date.now()), 20_000);
/** Until when WhatsApp keeps this number from writing to new people, while that lasts. */
export const limited = () => {
  const until = device()?.restricted_until;
  return until && until * 1000 > Math.max(minute(), Date.now()) ? until : undefined;
};
