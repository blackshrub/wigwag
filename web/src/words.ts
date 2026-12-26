// How times, numbers and states are said.
const day = 86_400_000;
const time = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
const weekday = new Intl.DateTimeFormat(undefined, { weekday: 'long' });
const date = new Intl.DateTimeFormat(undefined, { day: 'numeric', month: 'short' });
const year = new Intl.DateTimeFormat(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
const start = (at: number | Date) => new Date(at).setHours(0, 0, 0, 0);

export const clock = (at: number) => time.format(at * 1000);
export const dayOf = (at: number) => {
  const days = Math.round((start(Date.now()) - start(at * 1000)) / day);
  if (days === 0) return 'Today';
  if (days === 1) return 'Yesterday';
  if (days === -1) return 'Tomorrow';
  if (days > 0 && days < 7) return weekday.format(at * 1000);
  return (new Date(at * 1000).getFullYear() === new Date().getFullYear() ? date : year).format(at * 1000);
};
/** In a list: the time today, the day before that. */
export const when = (at: number) => (dayOf(at) === 'Today' ? clock(at) : dayOf(at));
export const moment = (at: number) => `${dayOf(at)}, ${clock(at)}`;
/** The same two in the middle of a sentence. */
const inside = (words: string) => words.replace(/^(Today|Yesterday|Tomorrow)/, (w) => w.toLowerCase());
export const inText = (at: number) => inside(moment(at));
export const dayInText = (at: number) => inside(dayOf(at));
export const lasts = (seconds: number) => {
  if (seconds < 60) return `${Math.max(0, Math.round(seconds))} s`;
  if (seconds < 3600) return `${Math.round(seconds / 60)} min`;
  const [h, m] = [Math.floor(seconds / 3600), Math.round((seconds % 3600) / 60)];
  return h < 24 ? (m ? `${h} h ${m} min` : `${h} h`) : many(Math.round(h / 24), 'day');
};
export const count = (n: number) => n.toLocaleString('en');
export const many = (n: number, one: string, more = `${one}s`) => `${count(n)} ${n === 1 ? one : more}`;

/** 6281200000001 as +62 812 0000 0001. Only a grouping, no claim about the plan of a country. */
export const phone = (address: string | null | undefined) => {
  const digits = (address ?? '').split('@')[0].split(':')[0];
  if (!/^\d{7,15}$/.test(digits)) return digits;
  const code = /^(1|7|2[07]|3[0-469]|4[013-9]|5[1-8]|6[0-6]|8[1246]|9[0-58])/.exec(digits)?.[0] ?? digits.slice(0, 3);
  const rest = digits.slice(code.length);
  return `+${code} ${rest.slice(0, 3)} ${(rest.slice(3).match(/.{1,4}/g) ?? []).join(' ')}`.trim();
};
export const isGroup = (chat: string) => chat.endsWith('@g.us');
export const titleOf = (chat: { id: string; name?: string | null }) =>
  chat.name || (isGroup(chat.id) ? 'Group without a name' : phone(chat.id));

/** The way of a message, in order. The last word of one that did not make it is `failed`. */
export const STATES = ['queued', 'sending', 'accepted', 'delivered', 'read'] as const;
const SAID: Record<string, string> = {
  waiting: 'Waits for approval',
  queued: 'Queued',
  sending: 'Sending',
  accepted: 'Accepted',
  delivered: 'Delivered',
  read: 'Read',
  played: 'Played',
  failed: 'Failed',
  cancelled: 'Cancelled',
  refused: 'Refused',
};
export const said = (state: string) => SAID[state] ?? state;

const KINDS: Record<string, string> = {
  image: 'Picture',
  video: 'Video',
  gif: 'GIF',
  video_note: 'Video note',
  voice: 'Voice message',
  audio: 'Sound',
  document: 'Document',
  sticker: 'Sticker',
  location: 'Place',
  live_location: 'Live location',
  contact: 'Contact',
  contacts: 'Contacts',
  poll: 'Poll',
  quiz: 'Quiz',
  event: 'Event',
  list: 'List',
  buttons: 'Buttons',
  carousel: 'Cards',
  album: 'Album',
  link: 'Link',
  product: 'Product',
  group_invite: 'Invitation to a group',
  location_request: 'Asks for a location',
  phone_request: 'Asks for a phone number',
  order: 'Order',
  unreadable: 'Not readable here',
  call: 'Call',
};
export const kind = (name: string | null | undefined) => (name ? (KINDS[name] ?? name.replaceAll('_', ' ')) : '');
