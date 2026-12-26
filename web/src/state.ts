// Who is signed in, which numbers there are, and which one is chosen.
import { createMemo, createSignal } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import { address, ask, lookAtDoor, raw, setSignedOut } from './api';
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
  let answer = await early;
  // A line that drops once is no reason to stop here.
  for (const wait of [300, 1200]) {
    if (answer && answer.status < 500) break;
    await new Promise((done) => setTimeout(done, wait));
    answer = await fetch(address('session'), { headers: { 'x-wigwag': '1' } }).catch(() => null);
  }
  if (!answer || answer.status >= 500) throw new Error('The gateway does not answer.');
  if (answer.ok) {
    enter(await answer.json());
    return greet();
  }
  lookAtDoor(answer);
  setMe(null);
}
/** Begins three chats for a guest who has none, so that there is something to look at. */
async function greet() {
  const who = me();
  const device = who?.devices[0]?.id;
  if (who?.name !== 'guest' || !who.demo || !device) return;
  const chats = await ask('GET /devices/{device}/chats', { device, limit: 1 }, { quiet: true });
  if (chats.chats.length) return;
  for (const { phone } of who.demo.slice(0, 3))
    await ask('POST /devices/{device}/messages/text', { device, to: phone, text: 'Your order is ready.' }, { quiet: true });
}
/** A number to try things with, on a server that gives them away. */
export async function practise() {
  const { key } = await (await raw('POST', '/guests', undefined, { quiet: true })).json();
  await signIn({ key });
  await greet();
  // The number linked itself in the meantime, before anybody listened.
  await readDevices();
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
