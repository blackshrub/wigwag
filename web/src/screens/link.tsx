// Linking a number. The code on the screen is always one that still works.
import { createSignal, onCleanup, onMount, Show } from 'solid-js';
import { ask, type Out, Refusal, root } from '../api';
import { listen } from '../live';
import { go, href, parts } from '../route';
import { devices, readDevices } from '../state';
import { Act, copy, Field, Head, Note, Sheet, tell, wrong } from '../ui/parts';
import { PairSteps, ScanSteps } from '../ui/steps';
import { inText, many } from '../words';

type Page = Out<'GET /devices/{device}/link-page'>;

/** The phone is with somebody else, who gets a page of their own for it. */
const Elsewhere = (p: { device: string }) => {
  const [page, setPage] = createSignal<Page>();
  const [open, setOpen] = createSignal(false);
  const [address, setAddress] = createSignal('');
  let who!: HTMLInputElement;
  const works = () => page() && !page()!.linked_at && page()!.tries_left > 0;
  onMount(() =>
    ask('GET /devices/{device}/link-page', { device: p.device }, { quiet: true }).then(setPage, (e) => {
      if (!(e instanceof Refusal && e.status === 404)) wrong(e);
    }),
  );
  const make = async () => {
    const made = await ask('POST /devices/{device}/link-page', { device: p.device, name: who.value.trim() || undefined });
    setPage(made);
    setOpen(false);
    setAddress(new URL(made.path!, location.origin).href);
  };
  const end = async () => {
    await ask('DELETE /devices/{device}/link-page', { device: p.device });
    setPage();
    setAddress('');
    tell('The link no longer works.');
  };
  return (
    <div class="elsewhere">
      <div>
        <h2>Is the phone with somebody else?</h2>
        <p class="quiet">
          <Show when={works()} fallback="Send them a link. They link the number themselves, and see nothing of this dashboard.">
            A link works until {inText(page()!.expires_at)}. It can give {many(page()!.tries_left, 'more code')}.
          </Show>
        </p>
      </div>
      <div class="row">
        <button type="button" class="btn" onClick={() => setOpen(true)}>
          {works() ? 'Make a new link' : 'Make a link'}
        </button>
        <Show when={works()}>
          <Act class="plain" run={end}>
            Cancel the link
          </Act>
        </Show>
      </div>
      <Show when={open()}>
        <Sheet
          title="A link for somebody else"
          onClose={() => setOpen(false)}
          foot={
            <Act class="go" run={make}>
              Make the link
            </Act>
          }
        >
          <div class="form">
            <Field label="Your business name" hint="The page shows it, so they know who asks. You can leave it empty.">
              <input class="in" ref={who} name="name" maxlength="60" placeholder="Harbour Bakery" />
            </Field>
            <Show when={works()}>
              <Note kind="ask">The link from before stops working.</Note>
            </Show>
          </div>
        </Sheet>
      </Show>
      <Show when={address()}>
        <Sheet
          title="Send this link"
          onClose={() => setAddress('')}
          foot={
            <Act class="go" run={() => copy(address(), 'Link copied')}>
              Copy the link
            </Act>
          }
        >
          <div class="form">
            <Field label="The link" hint="It is shown only now.">
              <textarea class="in mono fixed" rows="4" readonly onFocus={(e) => e.currentTarget.select()}>
                {address()}
              </textarea>
            </Field>
            <p>
              It works once, until {inText(page()!.expires_at)}. Whoever has it can link their number here, so send it only to the person
              you mean.
            </p>
          </div>
        </Sheet>
      </Show>
    </div>
  );
};

export const Link = () => {
  const [device, setDevice] = createSignal(parts()[1] ?? '');
  const [picture, setPicture] = createSignal('');
  const [code, setCode] = createSignal('');
  const [way, setWay] = createSignal<'scan' | 'type'>('scan');
  const [error, setError] = createSignal('');
  const [failed, setFailed] = createSignal<{ message: string; todo: string }>();
  let name!: HTMLInputElement;
  let number!: HTMLInputElement;
  let next: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(next));

  const done = async () => {
    clearTimeout(next);
    await readDevices();
    go(href('n', device(), 'number'), true);
  };
  const scan = async () => {
    clearTimeout(next);
    if (!device() || way() !== 'scan') return;
    try {
      const qr = await ask('GET /devices/{device}/qr', { device: device() }, { quiet: true });
      if (qr.linked) return done();
      if (qr.picture) setPicture(new URL(qr.picture, root).href);
      // Asked again just after the old one ends, also when the event about it is lost.
      next = setTimeout(scan, Math.max(2, (qr.expires_at ?? 0) - Date.now() / 1000 + 0.5) * 1000);
    } catch (e) {
      wrong(e);
      next = setTimeout(scan, 5000);
    }
  };
  /** A code is gone once it was scanned, and the news of that can come before this page listens. */
  const gone = () => {
    setPicture('');
    clearTimeout(next);
    next = setTimeout(scan, 1000);
  };
  onCleanup(
    listen((e) => {
      if (e.device !== device()) return;
      if (e.event === 'device.qr') scan();
      if (e.event === 'device.link_failed') setFailed(e.data as { message: string; todo: string });
      if (e.event === 'device.connected') done().catch(wrong);
    }),
  );
  onMount(() => (device() ? scan() : name.focus()));

  const make = async () => {
    const id = name.value
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, '-')
      .replace(/^-+|-+$/g, '');
    if (!id) return setError('Give it a short name, such as shop.');
    if (devices.some((d) => d.id === id)) return setError(`There is a number with the name ${id} already.`);
    await ask('POST /devices', { id });
    setDevice(id);
    go(href('link', id), true);
    scan();
  };
  const type = async () => {
    const digits = number.value.replace(/\D/g, '');
    if (digits.length < 7 || digits.startsWith('0'))
      return setError('Write the number with its country code, for example 62 812 3456 7890.');
    setError('');
    setCode((await ask('POST /devices/{device}/pair-code', { device: device(), phone: digits })).code);
  };
  return (
    <div class="page narrow">
      <Head
        title="Link a number"
        about="Your phone stays the owner of the number. Wigwag becomes one of its linked devices, like WhatsApp Web."
      />
      <Show
        when={device()}
        fallback={
          <form class="form" onSubmit={(e) => (e.preventDefault(), make().catch(wrong))}>
            <Field label="Name" hint="Only for you and your programs. It stands in every address of the API." wrong={error()}>
              <input class="in" ref={name} maxlength="40" placeholder="shop" autocapitalize="none" onInput={() => setError('')} />
            </Field>
            <div class="row">
              <button class="btn go" type="submit">
                Continue
              </button>
            </div>
          </form>
        }
      >
        <Show when={failed()}>
          {(f) => (
            <Note kind="bad">
              {f().message} {f().todo}
            </Note>
          )}
        </Show>
        <Show
          when={way() === 'scan'}
          fallback={
            <div class="form">
              <Field label="The number of the phone" hint="With its country code." wrong={error()}>
                <input class="in" ref={number} type="tel" inputmode="tel" autocomplete="tel" onInput={() => setError('')} />
              </Field>
              <div class="row">
                <Act class="go" run={type}>
                  {code() ? 'New code' : 'Show the code'}
                </Act>
                <button type="button" class="btn plain" onClick={() => (setWay('scan'), scan())}>
                  Scan a code instead
                </button>
              </div>
              <Show when={code()}>
                <button type="button" class="pair mono" onClick={() => copy(code())} aria-label={`Copy the code ${code()}`}>
                  {code()}
                </button>
                <PairSteps />
              </Show>
            </div>
          }
        >
          <div class="scan">
            <div class="qr">
              <Show when={picture()} fallback={<span class="busy" role="status" aria-label="Asking WhatsApp for a code" />}>
                <img src={picture()} alt="Code to scan with WhatsApp" width="264" height="264" onError={gone} />
              </Show>
            </div>
            <div class="form">
              <ScanSteps />
              <p class="quiet small">A new code appears here by itself when this one ends.</p>
              <button type="button" class="btn" onClick={() => (clearTimeout(next), setWay('type'))}>
                Type a code instead
              </button>
            </div>
          </div>
        </Show>
        <Elsewhere device={device()} />
        <Note kind="ask">Begin with a number you can spare. WhatsApp may restrict numbers that use unofficial programs.</Note>
      </Show>
    </div>
  );
};
