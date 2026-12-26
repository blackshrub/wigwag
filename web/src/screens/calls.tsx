// Calls of this number, and taking one with the microphone of this computer.
import { createSignal, For, onCleanup, Show } from 'solid-js';
import { address, ask, Refusal } from '../api';
import { listen } from '../live';
import { id, may } from '../state';
import type { Call, LiveCall } from '../types';
import { Icon } from '../ui/icons';
import { Act, Empty, Field, Head, Note, Sheet, tell, wrong } from '../ui/parts';
import { Listing, reading } from '../ui/reading';
import { lasts, moment, phone } from '../words';

const [live, setLive] = createSignal<LiveCall & { device: string }>();
const [mute, setMute] = createSignal(false);
const stopAll = (voice: MediaStream | undefined) => {
  for (const track of voice?.getTracks() ?? []) track.stop();
};
let line: { close: () => void } | undefined;

/** The first text on the wire is the token of the call. After that both sides send 16-bit sound, 16 kHz. */
async function connect(device: string, call: LiveCall) {
  const voice = await navigator.mediaDevices
    ?.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true } })
    .catch(() => undefined);
  if (!voice)
    tell('This page may not use the microphone, so you can listen and not talk. Browsers allow it only over HTTPS.', { bad: true });
  const sound = new AudioContext({ sampleRate: 16_000 });
  await sound.audioWorklet.addModule('sound.js');
  const node = new AudioWorkletNode(sound, 'line');
  node.connect(sound.destination);
  if (voice) sound.createMediaStreamSource(voice).connect(node);
  const wire = new WebSocket(
    address(`devices/${encodeURIComponent(device)}/calls/${encodeURIComponent(call.id)}/audio`).replace(/^http/, 'ws'),
  );
  wire.binaryType = 'arraybuffer';
  wire.onopen = () => wire.send(call.audio_token ?? '');
  wire.onmessage = (e) => e.data instanceof ArrayBuffer && node.port.postMessage(e.data, [e.data]);
  node.port.onmessage = (e) => wire.readyState === 1 && wire.send(mute() ? new Int16Array(960).buffer : e.data);
  line = { close: () => (wire.close(), stopAll(voice), void sound.close()) };
}
const over = () => {
  line?.close();
  line = undefined;
  setLive();
  setMute(false);
};
const look = () => {
  const now = live();
  if (!now) return;
  ask('GET /devices/{device}/calls/current', { device: now.device }, { quiet: true }).then(
    ({ call }) => (call?.id === now.id && call.state !== 'ended' ? setLive({ ...now, ...call }) : over()),
    () => {},
  );
};
listen((e) => {
  if (e.device !== live()?.device || !e.event.startsWith('call.')) return;
  if (['call.ended', 'call.terminate', 'call.reject'].includes(e.event)) over();
  else look();
});
const begin = async (device: string, call: LiveCall) => {
  setLive({ ...call, device });
  await connect(device, call);
};
export const answer = async (device: string, call: string) =>
  begin(device, await ask('POST /devices/{device}/calls/{call}/answer', { device, call, sound: 'client' }));

const SAID: Record<string, string> = {
  calling: 'Calling',
  ringing: 'It rings',
  connecting: 'Connecting',
  active: 'Talking',
  ended: 'Ended',
};
/** Stays on the screen on every page while a call goes on. */
export const CallBar = () => {
  const [now, setNow] = createSignal(Date.now() / 1000);
  // No event says that the sound began, so the call is asked how it goes.
  const tick = setInterval(() => {
    setNow(Date.now() / 1000);
    look();
  }, 1000);
  onCleanup(() => clearInterval(tick));
  const at = () => ({ device: live()!.device, call: live()!.id });
  return (
    <Show when={live()}>
      {(c) => (
        <section class="callbar" aria-label="Call">
          <Icon name="call" />
          <span class="names">
            <b class="num">{phone(c().peer)}</b>
            <small class="num">
              {SAID[c().state] ?? c().state}
              {c().answered_at ? ` ${lasts(Math.max(0, now() - c().answered_at!))}` : ''}
            </small>
          </span>
          <button
            type="button"
            class="icon"
            aria-pressed={mute()}
            aria-label={mute() ? 'Turn the microphone on' : 'Turn the microphone off'}
            onClick={() => setMute(!mute())}
          >
            <Icon name={mute() ? 'mute' : 'mic'} />
          </button>
          <Act class="no" icon="call" run={async () => (await ask('POST /devices/{device}/calls/{call}/hangup', at()), over())}>
            Hang up
          </Act>
        </section>
      )}
    </Show>
  );
};

const outcome = (c: Call) =>
  c.auto_rejected
    ? 'Refused by your setting'
    : c.answered_at
      ? c.ended_at
        ? lasts(c.ended_at - c.answered_at)
        : 'Talking'
      : c.direction === 'incoming'
        ? 'Missed'
        : 'Not answered';
export const Calls = () => {
  const [making, setMaking] = createSignal(false);
  let number!: HTMLInputElement;
  const list = reading<Call>(
    async () => (await ask('GET /devices/{device}/calls', { device: id(), limit: 100 }, { quiet: true })).calls,
    id,
    (e) => e.device === id() && e.event.startsWith('call'),
  );
  const call = async () => {
    const to = number.value.replace(/\D/g, '');
    if (to.length < 7) throw new Refusal(400, 'EMPTY', 'Write the number with its country code.');
    setMaking(false);
    await begin(id(), await ask('POST /devices/{device}/calls', { device: id(), to, sound: 'client' }));
    await list.read();
  };
  return (
    <>
      <div class="page">
        <Head title="Calls" about="Answer with the microphone of this computer, or call from here.">
          <Show when={may('send')}>
            <button type="button" class="btn go" onClick={() => setMaking(true)}>
              <Icon name="call" size={18} />
              Call somebody
            </button>
          </Show>
        </Head>
        <Listing
          of={list}
          empty={
            <Empty icon="call" title="No calls yet">
              <p>When somebody calls this number, the call stands here and you can answer it.</p>
            </Empty>
          }
        >
          <ul class="rows">
            <For each={list.all}>
              {(c) => {
                const rings = () => c.direction === 'incoming' && c.state === 'ringing' && !c.ended_at;
                return (
                  <li class="cells calls">
                    <Icon name={c.direction === 'incoming' ? 'down2' : 'outbox'} size={18} />
                    <b class="num">{c.group ? 'Group' : phone(c.from)}</b>
                    <span class={outcome(c) === 'Missed' ? 'bad' : 'quiet'}>
                      {rings() ? 'It rings now' : outcome(c)}
                      {c.video ? ', video' : ''}
                    </span>
                    <time class="quiet small num">{moment(c.started_at)}</time>
                    <Show when={rings() && may('send')}>
                      <span class="row why">
                        <Act class="go" icon="call" run={() => answer(id(), c.id)}>
                          Answer
                        </Act>
                        <Act
                          class="no"
                          run={() => ask('POST /devices/{device}/calls/{call}/reject', { device: id(), call: c.id }).then(list.read, wrong)}
                        >
                          Refuse
                        </Act>
                      </span>
                    </Show>
                    <Show when={c.recording_id}>
                      <audio
                        class="why"
                        controls
                        preload="none"
                        src={address(`devices/${encodeURIComponent(id())}/calls/${encodeURIComponent(c.id)}/recording`)}
                      />
                    </Show>
                  </li>
                );
              }}
            </For>
          </ul>
        </Listing>
      </div>
      <Show when={making()}>
        <Sheet
          title="Call somebody"
          onClose={() => setMaking(false)}
          foot={
            <Act class="go" icon="call" run={call}>
              Call
            </Act>
          }
        >
          <div class="form">
            <Field label="Number" hint="With its country code.">
              <input class="in num" ref={number} type="tel" inputmode="tel" />
            </Field>
            <Note>WhatsApp allows a call mostly to people who have a chat with you.</Note>
          </div>
        </Sheet>
      </Show>
    </>
  );
};
