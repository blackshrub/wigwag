// What somebody began to write and did not send. It stays in this browser, and goes when they sign out.
import { createStore } from 'solid-js/store';

const NAME = 'wigwag.draft.';
const kept = Object.keys(localStorage).filter((name) => name.startsWith(NAME));
const [drafts, setDrafts] = createStore<Record<string, string | undefined>>(
  Object.fromEntries(kept.map((name) => [name, localStorage.getItem(name) ?? undefined])),
);
// The same chat may be open in another tab.
addEventListener('storage', (e) => e.key?.startsWith(NAME) && setDrafts(e.key, e.newValue ?? undefined));

export const draft = (device: string, chat: string) => drafts[`${NAME}${device} ${chat}`] ?? '';
export const keep = (device: string, chat: string, text: string) => {
  const name = `${NAME}${device} ${chat}`;
  setDrafts(name, text.trim() ? text : undefined);
  if (text.trim()) localStorage.setItem(name, text);
  else localStorage.removeItem(name);
};
export const forget = () => {
  for (const name of Object.keys(drafts)) {
    localStorage.removeItem(name);
    setDrafts(name, undefined);
  }
};
