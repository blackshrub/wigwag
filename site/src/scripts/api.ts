import { call, copy, curl, paint, sandbox } from './sandbox';

interface Field { name: string; type: string; about: string; required?: boolean; sample?: string }
interface Op { id: string; verb: string; path: string; about: string; scope: string; in: Field[]; query: Field[]; fields: Field[]; body?: object }

const find = document.getElementById('find') as HTMLInputElement;
const sections = [...document.querySelectorAll<HTMLElement>('.list section')];
let loaded: Promise<Map<string, Op>> | undefined;
/** The newest id an answer gave, so that the next operation has something to work on. */
const known: Record<string, string> = {};

const load = () =>
  (loaded ??= fetch('/operations.json')
    .then((r) => r.json())
    .then((d) => new Map((Object.values(d.areas) as Op[][]).flat().map((op) => [op.id, op]))));

const make = <K extends keyof HTMLElementTagNameMap>(tag: K, more: Record<string, unknown> = {}, ...inside: (Node | string)[]): HTMLElementTagNameMap[K] => {
  const node = document.createElement(tag);
  Object.assign(node, more);
  node.append(...inside);
  return node;
};

/** Text with `code` in it. */
const words = (text: string) => text.split('`').map((part, i) => (i % 2 ? make('code', {}, part) : part));
const span = (ms: number) => (ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`);

/** A message is only queued when the answer comes. This tells how it went on. */
async function onward(id: string, tell: (text: string, bad: boolean) => void) {
  for (let i = 0; i < 40; i++) {
    const { status, body } = await call('GET', `/v1/devices/{device}/messages/${id}/story`);
    if (status >= 300) return;
    const { state, error } = body.message;
    const steps = body.steps.map((s: any) => `${s.state} ${span(s.after_ms)}`).join(', ');
    tell(state === 'failed' ? `${steps}. ${error}` : steps, state === 'failed');
    if (['read', 'failed'].includes(state)) return;
    await new Promise((done) => setTimeout(done, 250));
  }
}

function table(fields: Field[]): HTMLElement {
  return make('dl', {}, ...fields.map((f) =>
    make('div', {}, make('dt', {}, f.name, ' ', make('span', {}, f.type), ...(f.required ? [make('em', {}, 'needed')] : [])), make('dd', {}, ...words(f.about))),
  ));
}

async function fill(row: HTMLDetailsElement) {
  if (row.dataset.filled) return;
  row.dataset.filled = 'yes';
  const here = row.querySelector('script');
  const op: Op = here ? JSON.parse(here.textContent!) : (await load()).get(row.id)!;
  const area = op.path.split('/')[4] ?? '';
  const inputs = op.in.map((f) => ({ f, box: make('input', { value: known[`${area}/${f.name}`] ?? f.sample ?? '', placeholder: f.about.slice(0, 60) }) }));
  const asks = op.query.slice(0, 12);
  const query = asks.length ? make('input', { placeholder: asks.map((f) => `${f.name}=`).join('&').slice(0, 60) }) : undefined;
  const text = op.body ? make('textarea', { value: sessionStorage.getItem(`wigwag-body-${op.id}`) ?? JSON.stringify(op.body, null, 2), spellcheck: false, rows: 6 }) : undefined;
  text?.addEventListener('input', () => sessionStorage.setItem(`wigwag-body-${op.id}`, text.value));
  const [answer, said, then] = [make('pre', { hidden: true }), make('output'), make('p', { className: 'then', hidden: true })];
  let turn = 0;
  const run = make('button', { type: 'button', className: 'go' }, 'Run');
  const copied = make('button', { type: 'button', className: 'copy' }, 'Copy as curl');

  const path = () => {
    let made = op.path;
    for (const { f, box } of inputs) made = made.replace(`{${f.name}}`, encodeURIComponent(box.value.trim() || '-'));
    return query?.value ? `${made}?${query.value.replace(/^\?/, '')}` : made;
  };
  run.onclick = async () => {
    let body: unknown;
    said.className = 'no';
    try {
      body = text && JSON.parse(text.value);
    } catch (e) {
      return void (said.textContent = `This is not valid JSON: ${(e as Error).message}`);
    }
    run.disabled = true;
    said.className = '';
    said.textContent = 'Running…';
    then.hidden = true;
    const mine = ++turn;
    try {
      const got = await call(op.verb, path(), body);
      said.className = got.status < 400 ? '' : 'no';
      said.textContent = `${got.status} in ${got.ms} ms`;
      answer.hidden = false;
      answer.innerHTML = got.body === '' ? 'Done. There is nothing to show for this one.' : paint(got.body);
      const id = got.body?.id ?? got.body?.[0]?.id ?? got.body?.items?.[0]?.id;
      if (id) known[`${area}/id`] = String(id);
      if (op.verb === 'POST' && got.body?.state === 'queued') {
        onward(got.body.id, (text, bad) => {
          if (mine !== turn) return;
          then.hidden = false;
          then.textContent = text;
          then.classList.toggle('no', bad);
        }).catch(() => {});
      }
    } catch (e) {
      said.className = 'no';
      said.textContent = (e as Error).message;
    }
    run.disabled = false;
  };
  copied.onclick = async () => {
    const guest = await sandbox();
    copy(curl(op.verb, path().replace('{device}', guest.device), text && JSON.parse(text.value)).replace('$KEY', guest.key), copied);
  };

  const left = make('div', {});
  for (const [title, list] of [['Fields', op.fields], ['In the address', op.query]] as const) if (list.length) left.append(make('h3', {}, title), table(list));
  if (!left.childElementCount) left.append(make('h3', {}, 'Fields'), make('p', {}, 'None. The address says it all.'));
  const right = make('div', {});
  for (const { f, box } of inputs) right.append(make('label', {}, f.name, box));
  if (query) right.append(make('label', {}, 'After the question mark, if you like', query));
  if (text) right.append(make('label', {}, 'Body', text));
  if (op.scope === 'admin') right.append(make('p', { className: 'lead' }, 'This one needs an admin key. The sandbox does not hand those out, so Run shows you the refusal.'));
  right.append(make('div', { className: 'acts' }, run, copied, said), then, answer);
  row.append(make('div', { className: 'open' }, left, right));
}

/** The address keeps the search and the open operation, so both survive a reload and can be sent to somebody. */
function address(hash: string) {
  const word = find.value.trim();
  history.replaceState(null, '', `${location.pathname}${word ? `?find=${encodeURIComponent(word)}` : ''}${hash}`);
}
for (const row of document.querySelectorAll('details')) {
  row.addEventListener('toggle', () => {
    if (row.open) fill(row);
    if (row.dataset.quiet) return void delete row.dataset.quiet;
    if (row.open) address(`#${row.id}`);
    else if (location.hash === `#${row.id}`) address('');
  });
}

function search() {
  const words = find.value.toLowerCase().split(/\s+/).filter(Boolean);
  let any = false;
  for (const section of sections) {
    let some = 0;
    for (const row of section.querySelectorAll('details')) {
      const text = `${row.id.replaceAll('_', ' ')} ${row.querySelector('summary')!.textContent}`.toLowerCase();
      row.hidden = !words.every((w) => text.includes(w));
      some += Number(!row.hidden);
    }
    section.hidden = !some;
    document.querySelector(`aside a[href="#${section.id}"] span`)!.textContent = String(some);
    any ||= some > 0;
  }
  document.getElementById('none')!.hidden = any;
}
find.oninput = () => {
  search();
  address(location.hash);
};
function open() {
  const named = location.hash && document.getElementById(location.hash.slice(1));
  if (!(named instanceof HTMLDetailsElement)) return !!named;
  named.open = true;
  named.scrollIntoView();
  return true;
}
addEventListener('hashchange', open);
find.value = new URLSearchParams(location.search).get('find') ?? '';
if (find.value) search();
document.documentElement.classList.remove('finding');
const first = document.querySelector<HTMLDetailsElement>('details.first')!;
// On a wide screen one example is open from the start. A phone has no room for it.
if (!open() && !find.value && matchMedia('(min-width: 861px)').matches) {
  first.dataset.quiet = 'yes';
  first.open = true;
} else first.classList.remove('first');
