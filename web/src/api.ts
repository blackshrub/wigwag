// One way to ask the gateway. The types come from its own description, and every request is kept for "as code".
import { createSignal } from 'solid-js';
import type { Operations } from './types';

type Route = keyof Operations;
export type In<R extends Route> = Operations[R]['in'];
export type Out<R extends Route> = Operations[R]['out'];
export type Asked = { n: number; verb: string; path: string; body?: unknown; status: number; ms: number; at: number; answer?: unknown };

export class Refusal extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    /** The name of the field that has to be corrected. */
    readonly field?: string,
  ) {
    super(message);
  }
}

/** Something is missing in a form. It is said under the field. */
export const miss = (field: string, text: string) => new Refusal(400, 'EMPTY', text, field);

export const root = new URL('../v1/', document.baseURI).href;
/** The address of something below /v1, for a picture or a download. The cookie goes along by itself. */
export const address = (path: string) => root + path.replace(/^\//, '');

const [asked, setAsked] = createSignal<Asked[]>([]);

/** The newest requests first. Only this tab knows them. */
export { asked };

const [signedOut, setSignedOut] = createSignal(false);

export { setSignedOut, signedOut };

/** The server gives a practice number to everybody who asks. */
export const [playground, setPlayground] = createSignal(false);
export const lookAtDoor = (answer: Response) => setPlayground(answer.headers.has('x-wigwag-playground'));

let n = 0;
const refused = async (answer: Response) => {
  const said = await answer.json().catch(() => null);
  const error = said?.error ?? said;
  if (answer.status === 401) {
    lookAtDoor(answer);
    setSignedOut(true);
  }
  const refusal = new Refusal(answer.status, error?.code ?? 'UNKNOWN', error?.message ?? `The gateway answered with ${answer.status}.`);
  // "to: Write the number ..." names the field it means. The form that has it shows the words there.
  const [, field, words] = (refusal.code === 'VALIDATION_ERROR' && /^(\w+): ([\s\S]+)$/.exec(refusal.message)) || [];
  if (field) Object.assign(refusal, { field, message: words[0].toUpperCase() + words.slice(1) });
  return refusal;
};

export async function raw(
  verb: string,
  path: string,
  body?: unknown,
  options: { quiet?: boolean; signal?: AbortSignal; key?: string } = {},
): Promise<Response> {
  const form = body instanceof FormData;
  const headers: Record<string, string> = { 'x-wigwag': '1' };
  if (body !== undefined && !form) headers['content-type'] = 'application/json';
  if (options.key) headers['idempotency-key'] = options.key;
  const began = performance.now();
  const answer = await fetch(address(path), {
    method: verb,
    headers,
    body: form ? body : body === undefined ? undefined : JSON.stringify(body),
    signal: options.signal,
  }).catch((e) => {
    if (e?.name === 'AbortError') throw e;
    throw new Refusal(0, 'NO_CONNECTION', 'The gateway does not answer. Check that it runs and that you are connected to it.');
  });
  if (!options.quiet) {
    const shown = form ? Object.fromEntries([...body.entries()].map(([k, v]) => [k, typeof v === 'string' ? v : { file: v.name }])) : body;
    const entry = {
      n: ++n,
      verb,
      path: `/v1/${path.replace(/^\//, '')}`,
      body: shown,
      status: answer.status,
      ms: Math.round(performance.now() - began),
      at: Date.now(),
    };
    setAsked((all) => [entry, ...all].slice(0, 60));
  }
  if (!answer.ok) throw await refused(answer);
  return answer;
}

/** Path fields go into the path, the rest into the query of a GET or DELETE, or into the body. */
export const plan = (route: string, input: Record<string, unknown>) => {
  const [verb, pattern] = route.split(' ');
  const rest = { ...input };
  let path = pattern.replace(/\{(\w+)\}/g, (_, name: string) => {
    const value = String(rest[name] ?? '');
    delete rest[name];
    return encodeURIComponent(value);
  });
  const bare = verb === 'GET' || verb === 'DELETE';
  if (bare) {
    const query = new URLSearchParams();
    for (const [name, value] of Object.entries(rest))
      if (value !== undefined && value !== null && value !== '') query.set(name, String(value));
    if (query.size) path += `?${query}`;
  }
  return { verb, path, body: bare ? undefined : rest };
};

export async function ask<R extends Route>(
  route: R,
  input: In<R>,
  options: { quiet?: boolean; signal?: AbortSignal; key?: string } = {},
): Promise<Out<R>> {
  const { verb, path, body } = plan(route, input as Record<string, unknown>);
  const answer = await raw(verb, path, body, options);
  return answer.status === 204 ? (undefined as Out<R>) : answer.json();
}

/** Puts a file on the gateway and gives back what a message names it with. */
export async function upload(file: File): Promise<{ id: string; name: string }> {
  const form = new FormData();
  form.append('file', file, file.name);
  const kept = await (await raw('POST', '/media', form)).json();
  return { id: kept.id, name: file.name };
}

/** The description of the whole API, asked for once and as early as somebody goes to its screen. */
let described: Promise<unknown> | undefined;
export const book = () => {
  described ??= raw('GET', '/openapi.json', undefined, { quiet: true }).then((answer) => answer.json());
  described.catch(() => {
    described = undefined;
  });
  return described;
};
