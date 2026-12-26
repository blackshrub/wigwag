// The page where somebody links their own number. It knows its link, and nothing of the gateway behind it.
import { createSignal, Match, onCleanup, onMount, Show, Switch } from 'solid-js';
import { render } from 'solid-js/web';
import './styles/base.css';
import './styles/shell.css';
import './styles/guest.css';
import { Refusal } from './api';
import { Icon } from './ui/icons';
import { Act, copy, Field, Note, Toasts, wrong } from './ui/parts';
import { PairSteps, ScanSteps } from './ui/steps';
import { inText, many } from './words';

type Now = {
  state: 'ready' | 'codes' | 'linked';
  picture: string | null;
  name: string | null;
  until: number;
  tries_left: number;
  problem: string | null;
  /** What the list of linked devices on the phone calls this. */
  shown_as: string;
  mark: string;
};

const code = location.hash.slice(1);

// While somebody types the code in WhatsApp, a phone may drop this page. It comes back with the same code.
const KEPT = 'wigwag.pair';
const kept: { pair: string; typed: string } = (() => {
  try {
    const found = JSON.parse(sessionStorage.getItem(KEPT) ?? '');
    return found.code === code ? found : { pair: '', typed: '' };
  } catch {
    return { pair: '', typed: '' };
  }
})();

async function talk<T>(what: 'now' | 'begin', more: object, signal?: AbortSignal): Promise<T> {
  const answer = await fetch(new URL(`../link/${what}`, document.baseURI), {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ code, ...more }),
    signal,
  }).catch((e) => {
    throw e.name === 'AbortError' ? e : new Refusal(0, 'NO_CONNECTION', 'No connection. Try again when you are online.');
  });
  const said = await answer.json().catch(() => null);
  if (!answer.ok) throw new Refusal(answer.status, said?.code ?? 'UNKNOWN', said?.message ?? 'This did not work. Try again in a minute.');
  return said;
}

const PROBLEMS: Record<string, string> = {
  other_number:
    'Another number was linked here before, and this link only accepts that one. Use the phone with that number, or ask the person who sent you this link.',
  old_whatsapp: 'The WhatsApp on that phone is too old for this. Update it, then try again.',
  refused:
    'WhatsApp stopped the linking. Try again with a new code. If that fails too, update WhatsApp, and look under Linked devices: a phone takes four of them.',
};

/** Climbs from the ground to the top while the number gets linked. */
const Flag = (p: { state: string }) => (
  <svg class="climbs" data-state={p.state} viewBox="0 0 60 88" width="60" height="88" aria-hidden="true">
    <path class="mast-line" d="M4 5v80" />
    <circle class="knob" cx="4" cy="4" r="4" />
    <g class="cloth-up">
      <g class="cloth-wave">
        <path class="cloth" d="M6 0c9-4 15 4 25 1s15-4 23-1v32c-8-3-13-2-23 1s-16-5-25-1z" />
        <path class="heart" d="M20 9.500c6-1 11 1 19-1v15c-8 2-13 0-19 1z" />
      </g>
    </g>
  </svg>
);

const Page = () => {
  const [now, setNow] = createSignal<Now>();
  const [ended, setEnded] = createSignal('');
  const [away, setAway] = createSignal(false);
  // Nobody can scan the screen they hold in their hand.
  const [way, setWay] = createSignal<'scan' | 'type'>(
    kept.pair || matchMedia('(pointer: coarse) and (max-width: 700px)').matches ? 'type' : 'scan',
  );
  const [pair, setPair] = createSignal(kept.pair);
  const [begun, setBegun] = createSignal(false);
  const [error, setError] = createSignal('');
  const [typed, setTyped] = createSignal(kept.typed);
  let number!: HTMLInputElement;
  let asking = new AbortController();
  let gone = false;

  const take = (next: Now) => {
    if (next.state !== 'codes') {
      setPair('');
      sessionStorage.removeItem(KEPT);
    }
    if (next.state === 'codes') setBegun(true);
    setAway(false);
    setNow(next);
  };
  const lost = (e: unknown) => {
    if (e instanceof Refusal && e.status === 404) setEnded(e.message);
    else throw e;
  };
  /** Each question is answered when something is different, so the page hears of the link the moment it is there. */
  const follow = async () => {
    while (!gone && !ended() && now()?.state !== 'linked') {
      asking = new AbortController();
      const late = setTimeout(() => asking.abort(), 40_000);
      try {
        take(await talk<Now>('now', { mark: away() ? undefined : now()?.mark }, asking.signal));
      } catch (e) {
        if (e instanceof Refusal && e.status === 404) setEnded(e.message);
        else if ((e as Error).name !== 'AbortError') {
          setAway(true);
          await new Promise((next) => setTimeout(next, 2500));
        }
      } finally {
        clearTimeout(late);
      }
    }
  };
  // Back from WhatsApp, a phone may hold a question that nobody answers any more.
  const back = () => document.visibilityState === 'visible' && asking.abort();
  const other = () => location.reload();
  onMount(() => {
    follow();
    document.addEventListener('visibilitychange', back);
    addEventListener('hashchange', other);
  });
  onCleanup(() => {
    gone = true;
    asking.abort();
    document.removeEventListener('visibilitychange', back);
    removeEventListener('hashchange', other);
  });

  const begin = async (phone?: string) => {
    try {
      const said = await talk<{ pair_code: string | null; now: Now }>('begin', { phone });
      setPair(said.pair_code ?? '');
      take(said.now);
      if (said.pair_code) sessionStorage.setItem(KEPT, JSON.stringify({ code, pair: said.pair_code, typed: typed() }));
    } catch (e) {
      lost(e);
    }
  };
  const type = async () => {
    const digits = typed().replace(/\D/g, '');
    if (digits.length < 7 || digits.startsWith('0')) {
      setError('Write the number with its country code, for example 62 812 3456 7890.');
      return number.focus();
    }
    await begin(digits);
  };
  const turn = (to: 'scan' | 'type') => (setWay(to), setError(''));
  const who = () => now()?.name;
  const used = () => now()?.state === 'ready' && now()?.tries_left === 0;
  const over = () => now()?.state === 'ready' && begun();

  return (
    <main class="guest">
      <div class="sheet-of">
        <Flag state={!code || ended() || used() ? 'ended' : (now()?.state ?? 'ready')} />
        <Show when={away()}>
          <div role="status">
            <Note kind="ask">No connection. This page tries again by itself.</Note>
          </div>
        </Show>
        <Switch
          fallback={
            <Show when={!away()}>
              <span class="busy" role="status" aria-label="Opening the link" />
            </Show>
          }
        >
          <Match when={!code || ended() || used()}>
            <div class="say" role="status">
              <h1>This link no longer works</h1>
              <p>
                {used() ? 'Every code it had is used.' : 'It works once, and only for a while.'} Ask the person who sent it for a new one.
              </p>
            </div>
          </Match>
          <Match when={now()?.state === 'linked'}>
            <div class="say" role="status">
              <h1>Your number is linked</h1>
              <p>
                {who() ?? 'The service that sent you this link'} can work with it now. You can close this page and use WhatsApp as before.
              </p>
              <p class="quiet">
                To disconnect, open WhatsApp on your phone, go to <b>Linked devices</b>, tap <b>{now()!.shown_as}</b> and choose{' '}
                <b>Log out</b>.
              </p>
            </div>
          </Match>
          <Match when={now()}>
            {(n) => (
              <>
                <header class="say">
                  <h1>{who() ? `Link your WhatsApp number to ${who()}` : 'Link your WhatsApp number'}</h1>
                  <p>
                    {who() ?? 'The service that sent you this link'} will be able to read your chats and send messages as you. Go on only if
                    you know who sent you this link.
                  </p>
                  <Show when={n().state === 'ready' || (way() === 'type' && !pair())}>
                    <p class="quiet">WhatsApp may restrict numbers that are linked to unofficial programs like this one.</p>
                  </Show>
                </header>
                <Show when={n().problem && n().state !== 'linked'}>
                  <Note kind="bad">{PROBLEMS[n().problem!] ?? 'That did not work. Try again with a new code.'}</Note>
                </Show>
                <Show when={over() && !n().problem && n().tries_left > 0}>
                  <Note kind="ask">That code has expired. You can get a new one.</Note>
                </Show>
                <Show when={n().state === 'codes' || n().tries_left > 0}>
                  <Show
                    when={way() === 'scan'}
                    fallback={
                      <Show
                        when={pair()}
                        fallback={
                          <form
                            class="form"
                            onSubmit={(e) => (e.preventDefault(), e.currentTarget.querySelector<HTMLButtonElement>('.go')?.click())}
                          >
                            <Field label="Your WhatsApp number" hint="With its country code." wrong={error()}>
                              <input
                                class="in"
                                ref={number}
                                type="tel"
                                inputmode="tel"
                                autocomplete="tel"
                                placeholder="+62 812 3456 7890"
                                value={typed()}
                                onInput={(e) => (setTyped(e.currentTarget.value), setError(''))}
                              />
                            </Field>
                            <Act class="go" run={type}>
                              Get a code for WhatsApp
                            </Act>
                          </form>
                        }
                      >
                        <div class="form">
                          <button type="button" class="pair mono" onClick={() => copy(pair())} aria-label={`Copy the code ${pair()}`}>
                            <span>{pair().slice(0, 4)}</span>
                            <span>{pair().slice(4)}</span>
                            <Icon name="copy" size={20} />
                          </button>
                          <PairSteps />
                          <p class="quiet">WhatsApp may also show a notification on your phone that leads there.</p>
                        </div>
                      </Show>
                    }
                  >
                    <Show
                      when={n().state === 'codes'}
                      fallback={
                        <Act class="go" run={() => begin()}>
                          {over() ? 'Show a new code' : 'Show the code to scan'}
                        </Act>
                      }
                    >
                      <div class="scan">
                        <div class="qr">
                          <Show when={n().picture} fallback={<span class="busy" role="status" aria-label="Asking WhatsApp for a code" />}>
                            {(picture) => <img src={picture()} alt="Code to scan with WhatsApp" width="264" height="264" />}
                          </Show>
                        </div>
                        <ScanSteps />
                      </div>
                    </Show>
                  </Show>
                  <button type="button" class="btn plain other" onClick={() => turn(way() === 'scan' ? 'type' : 'scan')}>
                    {way() === 'scan' ? 'Use a phone number instead' : 'Show a code for another phone to scan'}
                  </button>
                </Show>
                <p class="quiet small">
                  This link works until {inText(n().until)}.{' '}
                  {n().tries_left > 0 ? `You can get ${many(n().tries_left, 'more code')}.` : 'This is its last code.'}
                </p>
              </>
            )}
          </Match>
        </Switch>
      </div>
      <Toasts />
    </main>
  );
};

addEventListener('unhandledrejection', (e) => (e.preventDefault(), wrong(e.reason)));
render(() => <Page />, document.getElementById('app')!);
