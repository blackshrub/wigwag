// A visitor's own device and key on the gateway behind this page. It lives for an hour.

export interface Guest { device: string; key: string; expires_at: number }
export interface Answer { status: number; ms: number; body: any }
/** The words of a refusal. */
export const reason = (body: any): string | undefined => body?.error?.message ?? body?.message;

export interface Told { id: number | null; event: string; device: string; at: number; ids?: string[]; data: any }

/** One pretend number of this visitor. Eka gets one of its own, because a refusal there holds back new chats. */
export function visitor(name = '') {
  const KEEP = `wigwag-sandbox${name}`;
  let current: Promise<Guest> | undefined;

  function kept(): Guest | undefined {
    try {
      const guest: Guest = JSON.parse(localStorage.getItem(KEEP) ?? '');
      if (guest.expires_at > Date.now() / 1000 + 60) return guest;
    } catch {}
  }

  async function enter(): Promise<Guest> {
    const answer = await fetch('/v1/guests', { method: 'POST' });
    const body = await answer.json().catch(() => undefined);
    if (!answer.ok) throw new Error(reason(body) ?? 'The sandbox does not answer. Try again in a minute.');
    // The pretend phone links itself in a moment.
    for (let i = 0; i < 20; i++) {
      const seen = await fetch(`/v1/devices/${body.device}`, { headers: { authorization: `Bearer ${body.key}` } });
      if ((await seen.json()).state === 'logged_in') break;
      await new Promise((done) => setTimeout(done, 60));
    }
    localStorage.setItem(KEEP, JSON.stringify(body));
    dispatchEvent(new CustomEvent('sandbox', { detail: body }));
    return body;
  }

  function sandbox(fresh = false): Promise<Guest> {
    if (fresh) current = undefined;
    const found = fresh ? undefined : kept();
    current ??= found ? Promise.resolve(found) : enter();
    current.catch(() => (current = undefined));
    return current;
  }

  /** `{device}` in the path becomes the device of this visitor. */
  async function call(method: string, path: string, body?: unknown, more: Record<string, string> = {}): Promise<Answer> {
    for (let turn = 0; ; turn++) {
      const guest = await sandbox(turn > 0);
      const headers: Record<string, string> = { authorization: `Bearer ${guest.key}`, ...more };
      if (body !== undefined) headers['content-type'] = 'application/json';
      const begin = performance.now();
      const answer = await fetch(path.replace('{device}', guest.device), { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
      const text = await answer.text();
      const ms = Math.round(performance.now() - begin);
      if (answer.status === 401 && turn === 0) continue;
      let parsed: any = text;
      try {
        parsed = JSON.parse(text);
      } catch {}
      return { status: answer.status, ms, body: parsed };
    }
  }

  /** Live events, from after the numbered one. Stops with the signal, and starts again by itself when the line drops. */
  async function follow(tell: (event: Told) => void, stop: AbortSignal, after?: number, ready?: () => void): Promise<void> {
    let last = after;
    while (!stop.aborted) {
      try {
        const guest = await sandbox();
        const from = last === undefined ? '' : `&after=${last}`;
        const answer = await fetch(`/v1/events?device=${guest.device}${from}`, { headers: { authorization: `Bearer ${guest.key}` }, signal: stop });
        if (!answer.ok || !answer.body) throw new Error();
        ready?.();
        const reader = answer.body.pipeThrough(new TextDecoderStream()).getReader();
        for (let rest = ''; ; ) {
          const { value, done } = await reader.read();
          if (done) break;
          const parts = (rest + value).split('\n\n');
          rest = parts.pop()!;
          for (const part of parts) {
            const data = part.split('\n').filter((line) => line.startsWith('data:')).map((line) => line.slice(5)).join('');
            if (!data) continue;
            const event: Told = JSON.parse(data);
            if (event.id) last = event.id;
            tell(event);
          }
        }
      } catch {}
      if (!stop.aborted) await new Promise((done) => setTimeout(done, 1000));
    }
  }

  return { sandbox, call, follow, has: () => !!kept() };
}

export const { sandbox, call, follow } = visitor();

/** Signs this visitor in to the dashboard of their own number. The gateway trades the key for a cookie. */
export async function openDashboard(guest: Promise<Guest>, chat?: string) {
  const { key, device } = await guest;
  const enter = { method: 'POST', headers: { 'content-type': 'application/json', 'x-wigwag': '1' }, body: JSON.stringify({ key }) };
  const answer = await fetch('/v1/session', enter);
  if (!answer.ok) throw new Error(reason(await answer.json().catch(() => undefined)) ?? 'The sandbox does not answer. Try again in a minute.');
  location.href = `/dashboard/n/${device}/inbox${chat ? `/${chat}` : ''}`;
}

const safe = (text: string) => text.replace(/[&<>]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' })[c]!);

export function paint(value: unknown): string {
  const text = typeof value === 'string' ? value : JSON.stringify(value, null, 2);
  return safe(text ?? '').replace(/("(?:\\.|[^"\\])*")(\s*:)?|\b(true|false|null|-?\d+(?:\.\d+)?)\b/g, (all, word, colon, plain) =>
    colon ? `<span class="k">${word}</span>${colon}` : word ? `<span class="s">${word}</span>` : plain ? `<span class="n">${plain}</span>` : all,
  );
}

export function curl(method: string, path: string, body?: unknown): string {
  const lines = [`curl ${method === 'GET' ? '' : `-X ${method} `}${location.origin}${path}`, `  -H "Authorization: Bearer $KEY"`];
  if (body !== undefined) lines.push(`  -H 'Content-Type: application/json'`, `  -d '${JSON.stringify(body).replace(/'/g, `'\\''`)}'`);
  return lines.join(' \\\n');
}

export async function copy(text: string, button: HTMLElement) {
  await navigator.clipboard.writeText(text);
  const before = button.textContent;
  button.textContent = 'Copied';
  setTimeout(() => (button.textContent = before), 1400);
}
