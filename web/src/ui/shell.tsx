// The frame around every screen: which number, where to go, and whether we still hear the gateway.
import { For, type JSX, type ParentProps, Show } from 'solid-js';
import { failures, followFailures } from '../failures';
import { connected } from '../live';
import { go, href, parts } from '../route';
import { device, devices, id, may, me, signOut } from '../state';
import type { Device } from '../types';
import { clock, phone } from '../words';
import { Icon, type IconName } from './icons';
import { Face, Menu } from './parts';

/** How a number is doing, in words a person can act on. */
export const doing = (d: Device): { text: string; kind: 'good' | 'ask' | 'bad' | '' } => {
  if (d.restricted_until && d.restricted_until > Date.now() / 1000)
    return { text: `No new chats until ${clock(d.restricted_until)}`, kind: 'ask' };
  if (d.state === 'logged_in') return { text: 'Connected', kind: 'good' };
  if (!d.jid) return { text: 'Not linked yet', kind: 'ask' };
  if (d.state === 'stopped') return { text: 'Stopped', kind: '' };
  return { text: d.state === 'logged_out' ? 'Logged out' : 'Connecting', kind: d.state === 'logged_out' ? 'bad' : 'ask' };
};
export const nameOf = (d: Device) => d.name || d.id;
/** Two numbers may have the same name. Then the last four digits say which one it is. */
const alike = (d: Device) => !!d.jid && devices.some((x) => x.id !== d.id && nameOf(x) === nameOf(d));

type Place = { to: string; word: string; icon: IconName; server?: boolean };
/** The screens there are. A screen appears here when it is built, and not before. */
export const PLACES: Place[] = [
  { to: 'inbox', word: 'Inbox', icon: 'inbox' },
  { to: 'outbox', word: 'Outbox', icon: 'outbox' },
  { to: 'blasts', word: 'Blasts', icon: 'blast' },
  { to: 'schedules', word: 'Schedules', icon: 'clock' },
  { to: 'replies', word: 'Automatic replies', icon: 'reply' },
  { to: 'calls', word: 'Calls', icon: 'call' },
  { to: 'number', word: 'Number', icon: 'number' },
  { to: 'webhooks', word: 'Webhooks', icon: 'hook', server: true },
  { to: 'keys', word: 'Keys', icon: 'key', server: true },
  { to: 'api', word: 'API', icon: 'code', server: true },
];
const link = (p: Place) => (p.server ? href(p.to) : href('n', id(), p.to));
const here = (p: Place) => (p.server ? parts()[0] === p.to : (!parts().length || parts()[0] === 'n') && (parts()[2] ?? 'inbox') === p.to);

const To = (p: { place: Place }) => (
  <a href={link(p.place)} aria-current={here(p.place) ? 'page' : undefined}>
    <Icon name={p.place.icon} />
    {p.place.word}
    <Show when={p.place.to === 'outbox' && failures().fresh}>
      {(n) => (
        <span class="badge bad count">
          {n() > 99 ? '99+' : n()}
          <span class="hidden"> not sent</span>
        </span>
      )}
    </Show>
  </a>
);

const LOOKS = { '': 'As the computer', light: 'Light', dark: 'Dark' } as const;
const look = (name: string) => {
  if (name) localStorage.setItem('wigwag.look', name);
  else localStorage.removeItem('wigwag.look');
  document.documentElement.dataset.look = name;
};

const Numbers = () => (
  <Menu
    label="Choose a number"
    class="which"
    button={() => (
      <Show when={device()} fallback={<span class="cut">No number yet</span>}>
        {(d) => (
          <>
            <Face id={d().id} name={nameOf(d())} />
            <span class="names">
              <b class="cut">
                {nameOf(d())}
                <Show when={alike(d())}>
                  <span class="which-one num"> …{d().jid?.split(/[:@]/)[0].slice(-4)}</span>
                </Show>
              </b>
              <small class={`cut ${doing(d()).kind}`}>
                {doing(d()).kind === 'ask' && d().restricted_until ? 'No new chats now' : doing(d()).text}
              </small>
            </span>
            <Icon name="down" size={16} />
          </>
        )}
      </Show>
    )}
  >
    <For each={devices}>
      {(d) => (
        <a href={href('n', d.id, parts()[0] === 'n' ? (parts()[2] ?? 'inbox') : 'inbox')} aria-current={d.id === id() ? 'true' : undefined}>
          <Face id={d.id} name={nameOf(d)} />
          <span class="names">
            <b class="cut">{nameOf(d)}</b>
            <small class="cut quiet">{d.jid ? phone(d.jid) : 'Not linked yet'}</small>
          </span>
        </a>
      )}
    </For>
    <Show when={may('session') && me()?.all_devices}>
      <hr />
      <button type="button" onClick={() => go(href('link'))}>
        <Icon name="plus" />
        Link another number
      </button>
    </Show>
  </Menu>
);

export const Shell = (p: ParentProps<{ above?: JSX.Element }>) => {
  followFailures();
  return (
    <div class="shell">
      <button type="button" class="btn skip" onClick={() => document.getElementById('main')?.focus()}>
        Skip the menu
      </button>
      <aside>
        <Numbers />
        <nav aria-label="Screens">
          <For each={PLACES.filter((x) => !x.server && x.to !== 'number')}>{(x) => <To place={x} />}</For>
          <To place={PLACES.find((x) => x.to === 'number')!} />
          <h3>Whole server</h3>
          <For each={PLACES.filter((x) => x.server && (x.to === 'api' || may('admin')))}>{(x) => <To place={x} />}</For>
          <Menu
            label="More screens"
            class="rest"
            up
            button={() => (
              <>
                <Icon name="more" />
                More
              </>
            )}
          >
            <For each={PLACES.slice(3).filter((x) => !x.server || x.to === 'api' || may('admin'))}>{(x) => <To place={x} />}</For>
          </Menu>
        </nav>
        <Menu
          label="Your sign-in and the look of this page"
          class="mine-menu"
          up
          button={() => (
            <>
              <Icon name="person" />
              <span class="cut">{me()?.name}</span>
            </>
          )}
        >
          <For each={Object.entries(LOOKS)}>
            {([name, word]) => (
              <button type="button" onClick={() => look(name)}>
                <Icon name={name === 'dark' ? 'moon' : 'sun'} />
                {word}
              </button>
            )}
          </For>
          <hr />
          <button type="button" onClick={signOut}>
            <Icon name="out" />
            Sign out
          </button>
        </Menu>
      </aside>
      <main id="main" tabindex={-1}>
        {p.above}
        <Show when={!connected()}>
          <p class="lost" role="status">
            No connection to the gateway. This page tries again by itself.
          </p>
        </Show>
        <Show when={me()?.demo}>
          <p class="demo">Demo. Nothing reaches WhatsApp.</p>
        </Show>
        <Show
          when={parts()[0] === 'n' && device()?.state !== 'logged_in' && (!device()?.jid || device()?.state === 'logged_out') && device()}
        >
          {(d) => (
            <p class="lost" role="status">
              {d().jid ? 'WhatsApp logged this number out.' : 'This number is not linked yet.'} Nothing goes out or comes in.{' '}
              <Show when={may('manage')}>
                <a href={href('link', d().id)}>{d().jid ? 'Link it again' : 'Link it now'}</a>
              </Show>
            </p>
          )}
        </Show>
        <div class="screen">{p.children}</div>
      </main>
    </div>
  );
};
