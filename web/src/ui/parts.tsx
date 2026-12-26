// The parts every screen is made of. One of each.
import { createEffect, createSignal, createUniqueId, For, type JSX, onCleanup, onMount, type ParentProps, Show } from 'solid-js';
import { Refusal } from '../api';
import { said } from '../words';
import { Icon, type IconName } from './icons';

/** A flag that climbs with the message and lies on the ground when it failed. */
export const Mast = (p: { state: string; word?: boolean }) => (
  <span class="state" title={said(p.state)}>
    <svg class="mast" viewBox="0 0 14 16" data-state={p.state} role="img" aria-label={said(p.state)}>
      <g class="all">
        <path class="pole" d="M2 1v14" />
        <g class="up">
          <g class="flag">
            <path class="cloth" d="M2 1h10v6H2z" />
            <path class="heart" d="M5.200 2.700h3.600v2.600H5.200z" />
          </g>
        </g>
      </g>
    </svg>
    <Show when={p.word}>
      <span>{said(p.state)}</span>
    </Show>
  </span>
);

const tone = (id: string) => [...id].reduce((sum, c) => (sum * 31 + c.charCodeAt(0)) >>> 0, 7) % 6;
export const Face = (p: { id: string; name?: string | null; group?: boolean }) => (
  <span class={`face tone${tone(p.id)}`} aria-hidden="true">
    <Show when={p.name && /\p{L}/u.test(p.name)} fallback={<Icon name={p.group ? 'people' : 'person'} />}>
      {[...(p.name ?? '').trim()].find((c) => /\p{L}/u.test(c))?.toUpperCase()}
    </Show>
  </span>
);

export const Note = (p: ParentProps<{ kind?: 'ask' | 'bad' | 'good'; icon?: IconName }>) => (
  <div class={`note ${p.kind ?? ''}`} role={p.kind === 'bad' ? 'alert' : undefined}>
    <Icon name={p.icon ?? (p.kind === 'good' ? 'check' : p.kind ? 'warn' : 'info')} />
    <div>{p.children}</div>
  </div>
);
export const Empty = (p: ParentProps<{ icon?: IconName; title: string }>) => (
  <div class="empty">
    <Show when={p.icon}>{(name) => <Icon name={name()} size={28} />}</Show>
    <h2>{p.title}</h2>
    {p.children}
  </div>
);
export const Waiting = (p: { rows?: number; high?: number }) => {
  // Shown only when an answer takes longer than a moment, so a fast one does not flicker.
  const [late, setLate] = createSignal(false);
  const t = setTimeout(() => setLate(true), 250);
  onCleanup(() => clearTimeout(t));
  return (
    <div class="waits" role="status" aria-label="Loading">
      <Show when={late()}>
        <For each={Array.from({ length: p.rows ?? 6 })}>{() => <div class={`wait h${p.high ?? 56}`} />}</For>
      </Show>
    </div>
  );
};

type Toast = { id: number; text: string; bad?: boolean; act?: { word: string; run: () => void } };
const [toasts, setToasts] = createSignal<Toast[]>([]);
let last = 0;
export function tell(text: string, more: Omit<Toast, 'id' | 'text'> = {}) {
  const id = ++last;
  // The same words again take the place of the ones before, so that saving five things is not a pile of five.
  setToasts((all) => [...all.filter((t) => t.text !== text).slice(-2), { id, text, ...more }]);
  setTimeout(() => setToasts((all) => all.filter((t) => t.id !== id)), more.bad || more.act ? 8000 : 3500);
}
export const wrong = (e: unknown) => {
  if ((e as Error)?.name !== 'AbortError')
    tell(e instanceof Refusal ? e.message : `This did not work: ${(e as Error)?.message ?? e}`, { bad: true });
};
export const Toasts = () => {
  let box!: HTMLDivElement;
  // In the top layer, so that it is seen over an open window.
  createEffect(() => {
    if (toasts().length) {
      box.hidePopover();
      box.showPopover();
    }
  });
  return (
    <div class="toasts" popover="manual" ref={box} aria-live="polite">
      <For each={toasts()}>
        {(t) => (
          <div class={t.bad ? 'toast bad' : 'toast'}>
            <span>{t.text}</span>
            <Show when={t.act}>
              {(act) => (
                <button
                  type="button"
                  onClick={() => {
                    act().run();
                    setToasts((all) => all.filter((x) => x !== t));
                  }}
                >
                  {act().word}
                </button>
              )}
            </Show>
          </div>
        )}
      </For>
    </div>
  );
};
export const copy = (text: string, what = 'Copied') =>
  (navigator.clipboard?.writeText(text) ?? Promise.reject()).then(
    () => tell(what),
    () => {
      // Without HTTPS a browser has no clipboard for a page, and the old way still works.
      const area = Object.assign(document.createElement('textarea'), { value: text });
      (document.querySelector('dialog[open]') ?? document.body).append(area);
      area.select();
      document.execCommand('copy');
      area.remove();
      tell(what);
    },
  );

/** A button that says when its work goes on, cannot be pressed twice, and shows what went wrong. */
export const Act = (p: ParentProps<{ run: () => unknown; class?: string; icon?: IconName; disabled?: boolean; title?: string }>) => {
  const [busy, setBusy] = createSignal(false);
  let button!: HTMLButtonElement;
  const press = async () => {
    if (busy()) return;
    setBusy(true);
    // What the last try said is over.
    setToasts((all) => all.filter((t) => !t.bad));
    try {
      await p.run();
    } catch (e) {
      const field = e instanceof Refusal && e.field && button.closest('dialog, .page')?.querySelector<HTMLElement>(`[name="${e.field}"]`);
      if (field) {
        field.dispatchEvent(new CustomEvent('missed', { detail: (e as Error).message, bubbles: true }));
        field.focus();
      } else wrong(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <button
      type="button"
      ref={button}
      class={`btn ${p.class ?? ''}`}
      onClick={press}
      disabled={p.disabled}
      aria-busy={busy()}
      title={p.title}
    >
      <Show when={!busy()} fallback={<span class="busy" />}>
        <Show when={p.icon}>{(name) => <Icon name={name()} size={18} />}</Show>
      </Show>
      {p.children}
    </button>
  );
};

/** A window from the side for making and changing things. Escape, the cross and the back button close it, and ask first
 *  when somebody has begun to fill it in. */
export const Sheet = (p: ParentProps<{ title: string; onClose: () => void; foot?: JSX.Element; wide?: boolean }>) => {
  let box!: HTMLDialogElement;
  let begun = false;
  let asking = false;
  const mine = createUniqueId();
  const step = () => history.pushState({ ...history.state, window: mine }, '');
  const leave = async () => {
    if (asking) return;
    asking = true;
    const yes = !begun || (await sure('Close without saving?', 'What you filled in here is not kept.', 'Close it', true, 'Go on writing'));
    asking = false;
    if (yes) p.onClose();
    return yes;
  };
  const back = async () => {
    if (history.state?.window !== mine && !(await leave())) step();
  };
  onMount(() => {
    box.showModal();
    step();
    addEventListener('popstate', back);
  });
  onCleanup(() => {
    removeEventListener('popstate', back);
    // Later, because whoever saved may go to a new address right now, and that takes the place of this step.
    setTimeout(() => history.state?.window === mine && history.back());
  });
  return (
    <dialog
      class={p.wide ? 'sheet wide' : 'sheet'}
      ref={box}
      onCancel={(e) => e.target === box && (e.preventDefault(), leave())}
      onKeyDown={(e) => e.key === 'Escape' && !box.querySelector(':popover-open') && (e.preventDefault(), leave())}
      onInput={() => {
        begun = true;
      }}
      onChange={() => {
        begun = true;
      }}
      onClose={(e) => e.target === box && p.onClose()}
      aria-label={p.title}
    >
      <header>
        <h2>{p.title}</h2>
        <button type="button" class="icon" aria-label="Close" onClick={leave}>
          <Icon name="x" />
        </button>
      </header>
      <div class="body">{p.children}</div>
      <Show when={p.foot}>
        <footer>{p.foot}</footer>
      </Show>
    </dialog>
  );
};

type Question = { title: string; text: string; word: string; bad?: boolean; stay: string; answer: (yes: boolean) => void };
const [question, setQuestion] = createSignal<Question>();
/** Only for what nothing can undo. */
export const sure = (title: string, text: string, word: string, bad = true, stay = 'Keep it') =>
  new Promise<boolean>((answer) => setQuestion({ title, text, word, bad, stay, answer }));
export const Questions = () => (
  <Show when={question()} keyed>
    {(q) => {
      let box!: HTMLDialogElement;
      let yes = false;
      onMount(() => box.showModal());
      return (
        <dialog class="ask-box" ref={box} onClose={() => (setQuestion(), q.answer(yes))} aria-label={q.title}>
          <h2>{q.title}</h2>
          <p class="quiet">{q.text}</p>
          <div class="row end">
            <button type="button" class="btn" onClick={() => box.close()}>
              {q.stay}
            </button>
            <button type="button" class={q.bad ? 'btn no' : 'btn go'} onClick={() => ((yes = true), box.close())}>
              {q.word}
            </button>
          </div>
        </dialog>
      );
    }}
  </Show>
);

/** A button with choices behind it. The browser closes it, and keeps it above everything. */
export const Menu = (p: ParentProps<{ button: (open: () => boolean) => JSX.Element; label: string; class?: string; up?: boolean }>) => {
  const id = createUniqueId();
  const [open, setOpen] = createSignal(false);
  let button!: HTMLButtonElement;
  let box!: HTMLDivElement;
  const place = () => {
    const at = button.getBoundingClientRect();
    const size = box.getBoundingClientRect();
    const below = at.bottom + size.height + 8 < innerHeight && !p.up;
    box.style.top = `${below ? at.bottom + 4 : Math.max(8, at.top - size.height - 4)}px`;
    box.style.left = `${Math.max(8, Math.min(at.left, innerWidth - size.width - 8))}px`;
  };
  const move = (e: KeyboardEvent) => {
    const all = [...box.querySelectorAll<HTMLElement>('button, a')];
    const at = all.indexOf(document.activeElement as HTMLElement);
    const to = e.key === 'ArrowDown' ? at + 1 : e.key === 'ArrowUp' ? at - 1 : undefined;
    if (to === undefined) return;
    e.preventDefault();
    all.at(to % all.length)?.focus();
  };
  return (
    <>
      <button type="button" ref={button} class={p.class ?? 'icon'} popovertarget={id} aria-expanded={open()} aria-label={p.label}>
        {p.button(open)}
      </button>
      <div
        class="menu"
        popover
        id={id}
        ref={box}
        onKeyDown={move}
        onClick={(e) => (e.target as Element).closest('button, a') && box.hidePopover()}
        onToggle={(e) => (setOpen(e.newState === 'open'), open() && (place(), box.querySelector<HTMLElement>('button, a')?.focus()))}
      >
        <Show when={open()}>{p.children}</Show>
      </div>
    </>
  );
};

export const Field = (p: ParentProps<{ label: string; hint?: JSX.Element; wrong?: string | false }>) => {
  const [missed, setMissed] = createSignal('');
  const mark = (e: Event, text: string) => {
    setMissed(text);
    (e.target as Element).setAttribute('aria-invalid', String(!!text));
  };
  return (
    // biome-ignore lint/a11y/noLabelWithoutControl: the field is what the caller puts inside.
    <label
      class="field"
      ref={(box) => box.addEventListener('missed', (e) => mark(e, (e as CustomEvent<string>).detail))}
      onInput={(e) => missed() && mark(e, '')}
    >
      <span>{p.label}</span>
      {p.children}
      <Show
        when={p.wrong || missed()}
        fallback={
          <Show when={p.hint}>
            <span class="hint">{p.hint}</span>
          </Show>
        }
      >
        <span class="wrong" role="alert">
          {p.wrong || missed()}
        </span>
      </Show>
    </label>
  );
};
export const Switch = (p: ParentProps<{ on: boolean; set: (on: boolean) => void; label: string; hint?: string; disabled?: boolean }>) => (
  <label class="switch">
    <span>
      <b>{p.label}</b>
      <Show when={p.hint}>
        <br />
        <span class="quiet small">{p.hint}</span>
      </Show>
    </span>
    <input
      type="checkbox"
      role="switch"
      aria-checked={p.on}
      checked={p.on}
      disabled={p.disabled}
      onChange={(e) => p.set(e.currentTarget.checked)}
    />
  </label>
);
export const Tick = (p: { on: boolean; set: (on: boolean) => void; label: JSX.Element; hint?: string }) => (
  <label class="tick">
    <input type="checkbox" checked={p.on} onChange={(e) => p.set(e.currentTarget.checked)} />
    <span>{p.label}</span>
    <Show when={p.hint}>
      <small>{p.hint}</small>
    </Show>
  </label>
);
/** The head of a screen: what it is, one line about it, and the one thing to do. */
export const Head = (p: ParentProps<{ title: string; about?: JSX.Element }>) => (
  <header class="head">
    <div>
      <h1>{p.title}</h1>
      <Show when={p.about}>
        <p class="quiet">{p.about}</p>
      </Show>
    </div>
    <div class="row">{p.children}</div>
  </header>
);
