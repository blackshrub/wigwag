// Where we are, as an address that can be sent to somebody: n/<number>/inbox/<chat>, or webhooks/<id>.
import { createSignal } from 'solid-js';

const base = new URL(document.baseURI).pathname;
const read = () =>
  location.pathname
    .slice(base.length)
    .split('/')
    .filter(Boolean)
    .map((part) => decodeURIComponent(part));

const [parts, setParts] = createSignal(read(), { equals: (a, b) => a.join('/') === b.join('/') });

export { parts };
export const href = (...to: (string | undefined)[]) =>
  base +
  to
    .filter((p): p is string => !!p)
    .map(encodeURIComponent)
    .join('/');

export function go(to: string, replace = false) {
  if (to === location.pathname) return;
  // An open window has its own step in the history, and what comes after it takes that place.
  history[replace || history.state?.window ? 'replaceState' : 'pushState']({ inside: true }, '', to);
  setParts(read());
}
/** Back to where the person came from, or to `to` when the page was opened here. */
export const back = (to: string) => (history.state?.inside ? history.back() : go(to, true));
addEventListener('popstate', () => setParts(read()));

/** One listener for every link, so a link stays a link: it opens in a new tab and can be copied. */
addEventListener('click', (e) => {
  const a = (e.target as Element).closest?.('a');
  if (!a || e.defaultPrevented || e.button || e.metaKey || e.ctrlKey || e.shiftKey || a.target || a.hasAttribute('download')) return;
  if (a.origin !== location.origin || !a.pathname.startsWith(base)) return;
  e.preventDefault();
  go(a.pathname);
});
