// What a webhook was told, and how it took it, in words.
import type { Delivery } from '../types';
import { titleOf } from '../words';

/** How a webhook took what it was told. */
export const ANSWER: Record<string, [string, string]> = {
  delivered: ['Got it', 'good'],
  waiting: ['Tries again', 'ask'],
  failed: ['Failed', 'bad'],
};

/** Whom an event is about, and what it says: "Ana, read". */
export const about = (d: Delivery) => {
  if (d.event === 'test') return 'A test from here';
  const it = ((d.body as { payload?: Record<string, unknown> } | undefined)?.payload ?? {}) as Record<string, unknown>;
  const word = (name: string) => (typeof it[name] === 'string' ? (it[name] as string) : '');
  const who = d.name || (word('chat_id') ? titleOf({ id: word('chat_id') }) : '');
  if (word('body')) return who ? `${who}: ${word('body')}` : word('body');
  return [who, word('receipt_type') || word('state')].filter(Boolean).join(', ');
};
