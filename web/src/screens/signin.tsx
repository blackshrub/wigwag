// The door. One field, because most people have one key.
import { createSignal, Show } from 'solid-js';
import { playground } from '../api';
import { practise, signIn } from '../state';
import { Field } from '../ui/parts';

export const SignIn = (p: { why?: string }) => {
  const [login, setLogin] = createSignal(false);
  const [wrong, setWrong] = createSignal(p.why ?? '');
  const [busy, setBusy] = createSignal(false);
  const [own, setOwn] = createSignal(false);
  const [no, setNo] = createSignal('');
  let user: HTMLInputElement | undefined;
  let secret!: HTMLInputElement;
  const enter = async (e: SubmitEvent) => {
    e.preventDefault();
    if (busy()) return;
    if (!secret.value.trim()) {
      setWrong(login() ? 'Enter your password.' : 'Paste your API key.');
      return secret.focus();
    }
    setBusy(true);
    try {
      await signIn({ key: login() ? `${user?.value.trim()}:${secret.value}` : secret.value.trim() });
    } catch (error) {
      setWrong(login() ? 'This user name and password do not fit.' : (error as Error).message);
      setBusy(false);
      secret.focus();
    }
  };
  const tryIt = async () => {
    if (busy()) return;
    setBusy(true);
    await practise().catch((error) => setNo((error as Error).message));
    setBusy(false);
  };
  return (
    <main class="door">
      <Show
        when={own() || !playground()}
        fallback={
          <div class="form">
            <img src="icon.svg" alt="" width="56" height="56" />
            <h1>Try the dashboard</h1>
            <p>You get a practice number of your own for an hour. Nothing you send reaches WhatsApp.</p>
            <button class="btn go" type="button" aria-busy={busy()} onClick={tryIt}>
              <Show when={busy()}>
                <span class="busy" />
              </Show>
              Open with a practice number
            </button>
            <p class="wrong" role="alert">
              {no()}
            </p>
            <button class="btn plain" type="button" onClick={() => setOwn(true)}>
              I have an API key
            </button>
          </div>
        }
      >
        <form onSubmit={enter} class="form" novalidate>
          <img src="icon.svg" alt="" width="56" height="56" />
          <h1>Sign in to Wigwag</h1>
          <Show when={login()}>
            <Field label="User name">
              <input class="in" ref={user} name="username" autocomplete="username" autocapitalize="none" spellcheck={false} />
            </Field>
          </Show>
          <Field
            label={login() ? 'Password' : 'API key'}
            wrong={wrong()}
            hint={
              login() ? undefined : (
                <>
                  It is in the file <code>api-key</code> in the data folder of the gateway.
                </>
              )
            }
          >
            <input
              class="in"
              ref={secret}
              type="password"
              name="password"
              autocomplete="current-password"
              aria-invalid={!!wrong()}
              onInput={() => setWrong('')}
            />
          </Field>
          <button class="btn go" type="submit" aria-busy={busy()}>
            <Show when={busy()}>
              <span class="busy" />
            </Show>
            Sign in
          </button>
          <button class="btn plain" type="button" onClick={() => (setLogin(!login()), setWrong(''))}>
            {login() ? 'Use an API key' : 'Use a user name and password'}
          </button>
        </form>
      </Show>
    </main>
  );
};
