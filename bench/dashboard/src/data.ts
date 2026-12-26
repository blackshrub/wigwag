// The same inbox for every candidate: 400 chats, and a thread of 600 messages.
export type Message = { id: string; mine: boolean; text: string; at: number; state: string };
export type Chat = { id: string; name: string; last: string; unread: number; at: number };
export const STATES = ['queued', 'sending', 'accepted', 'delivered', 'read'];
const WORDS = 'the order is ready for you today and we can bring it to your house after four if somebody is at home please say which door'.split(' ');
const words = (seed: number, n: number) => Array.from({ length: n }, (_, i) => WORDS[(seed * 7 + i * 13) % WORDS.length]).join(' ');
export const chats = (n = 400): Chat[] => Array.from({ length: n }, (_, i) => ({ id: `c${i}`, name: `Person ${i}`, last: words(i, 6), unread: i % 7 === 0 ? (i % 5) + 1 : 0, at: 1_798_000_000 - i * 977 }));
export const thread = (chat: string, n = 600): Message[] => {
  const seed = Number(chat.slice(1));
  return Array.from({ length: n }, (_, i) => ({ id: `${chat}-${i}`, mine: (i + seed) % 3 !== 0, text: words(seed + i, 4 + ((i * 5) % 23)), at: 1_798_000_000 + i * 61, state: STATES[4] }));
};
export const clock = (at: number) => new Date(at * 1000).toISOString().slice(11, 16);
export type Run = { open(chat: string): void; state(id: string, state: string): void; add(message: Message): void; type(text: string): void };
declare global { interface Window { run: Run; ready: boolean } }
