import { createSignal, lazy, Match, onMount, Show, Suspense, Switch } from 'solid-js';
import { render } from 'solid-js/web';
import './styles/base.css';
import './styles/shell.css';
import './styles/inbox.css';
import './styles/work.css';
import { book, signedOut } from './api';
import { parts } from './route';
import { Inbox } from './screens/inbox';
import { Link } from './screens/link';
import { NumberScreen } from './screens/number';
import { SignIn } from './screens/signin';
import { begin, devices, me } from './state';
import { Empty, Questions, Toasts, wrong } from './ui/parts';
import { Shell } from './ui/shell';

// The inbox comes with the page. The others are fetched when somebody opens them.
const Outbox = lazy(() => import('./screens/outbox').then((m) => ({ default: m.Outbox })));
const Blasts = lazy(() => import('./screens/blasts').then((m) => ({ default: m.Blasts })));
const Schedules = lazy(() => import('./screens/schedules').then((m) => ({ default: m.Schedules })));
const Replies = lazy(() => import('./screens/replies').then((m) => ({ default: m.Replies })));
const Calls = lazy(() => import('./screens/calls').then((m) => ({ default: m.Calls })));
const CallBar = lazy(() => import('./screens/calls').then((m) => ({ default: m.CallBar })));
const Webhooks = lazy(() => import('./screens/webhooks').then((m) => ({ default: m.Webhooks })));
const Keys = lazy(() => import('./screens/keys').then((m) => ({ default: m.Keys })));
const Api = lazy(() => (book(), import('./screens/api')).then((m) => ({ default: m.Api })));

declare global {
  interface Window {
    early?: Promise<Response | null>;
  }
}

// Whatever nobody caught is still told to the person who pressed the button.
addEventListener('unhandledrejection', (e) => (e.preventDefault(), wrong(e.reason)));

const App = () => {
  const [why, setWhy] = createSignal('');
  const [down, setDown] = createSignal(false);
  onMount(() => begin(window.early).catch((e) => (me() === null ? setWhy(e.message) : setDown(true))));
  return (
    <>
      <Switch>
        <Match when={down()}>
          <Empty icon="warn" title="The gateway does not answer">
            <p>Check that it runs, then load this page again.</p>
            <button type="button" class="btn go" onClick={() => location.reload()}>
              Load again
            </button>
          </Empty>
        </Match>
        <Match when={me() === null || signedOut()}>
          <SignIn why={why()} />
        </Match>
        <Match when={me()}>
          <Shell
            above={
              <Suspense>
                <CallBar />
              </Suspense>
            }
          >
            <Suspense>
              <Switch
                fallback={
                  <Show when={devices.length} fallback={<NumberScreen />}>
                    <Inbox />
                  </Show>
                }
              >
                <Match when={parts()[0] === 'link'}>
                  <Link />
                </Match>
                <Match when={parts()[0] === 'webhooks'}>
                  <Webhooks />
                </Match>
                <Match when={parts()[0] === 'keys'}>
                  <Keys />
                </Match>
                <Match when={parts()[0] === 'api'}>
                  <Api />
                </Match>
                <Match when={parts()[2] === 'number' || !devices.length}>
                  <NumberScreen />
                </Match>
                <Match when={parts()[2] === 'outbox'}>
                  <Outbox />
                </Match>
                <Match when={parts()[2] === 'blasts'}>
                  <Blasts />
                </Match>
                <Match when={parts()[2] === 'schedules'}>
                  <Schedules />
                </Match>
                <Match when={parts()[2] === 'replies'}>
                  <Replies />
                </Match>
                <Match when={parts()[2] === 'calls'}>
                  <Calls />
                </Match>
              </Switch>
            </Suspense>
          </Shell>
        </Match>
      </Switch>
      <Questions />
      <Toasts />
    </>
  );
};
render(() => <App />, document.getElementById('app')!);
