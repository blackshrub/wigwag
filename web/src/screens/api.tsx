// The way from this dashboard to a program: every request made here, and every operation there is, as code.
import { createMemo, createResource, createSignal, For, Show } from 'solid-js';
import { type Asked, asked, book } from '../api';
import { id } from '../state';
import { Icon } from '../ui/icons';
import { copy, Head } from '../ui/parts';

const LANGUAGES = ['curl', 'TypeScript', 'Python', 'PHP', 'Go'] as const;
type Language = (typeof LANGUAGES)[number];
const quote = (text: string) => JSON.stringify(text);
const python = (x: unknown): string =>
  x === null
    ? 'None'
    : x === true
      ? 'True'
      : x === false
        ? 'False'
        : Array.isArray(x)
          ? `[${x.map(python).join(', ')}]`
          : typeof x === 'object'
            ? `{${Object.entries(x as object)
                .filter(([, v]) => v !== undefined)
                .map(([k, v]) => `${quote(k)}: ${python(v)}`)
                .join(', ')}}`
            : JSON.stringify(x);
const single = (text: string) => `'${text.replaceAll('\\', '\\\\').replaceAll("'", "\\'")}'`;
const php = (x: unknown): string =>
  Array.isArray(x)
    ? `[${x.map(php).join(', ')}]`
    : x && typeof x === 'object'
      ? `[${Object.entries(x)
          .filter(([, v]) => v !== undefined)
          .map(([k, v]) => `${single(k)} => ${php(v)}`)
          .join(', ')}]`
      : typeof x === 'string'
        ? single(x)
        : JSON.stringify(x);

/** The key is read from the surroundings of the program, so that nobody pastes one into a repository. */
export const code = (language: Language, { verb, path, body }: Pick<Asked, 'verb' | 'path' | 'body'>) => {
  const url = new URL(path.replace(/^\//, '../'), document.baseURI).href;
  const json = body === undefined ? undefined : JSON.stringify(body, null, 2);
  const flat = body === undefined ? undefined : JSON.stringify(body);
  if (language === 'curl')
    return `curl ${verb === 'GET' ? '' : `-X ${verb} `}'${url}' \\\n  -H "Authorization: Bearer $WIGWAG_KEY"${json ? ` \\\n  -H 'Content-Type: application/json' \\\n  -d '${json.replaceAll("'", "'\\''")}'` : ''}`;
  if (language === 'TypeScript')
    return `const answer = await fetch(${quote(url)}, {\n  method: ${quote(verb)},\n  headers: {\n    Authorization: \`Bearer \${process.env.WIGWAG_KEY}\`,${json ? `\n    'Content-Type': 'application/json',` : ''}\n  },${json ? `\n  body: JSON.stringify(${json.replaceAll('\n', '\n  ')}),` : ''}\n});\nif (!answer.ok) throw new Error((await answer.json()).error.message);\nconsole.log(await answer.json());`;
  if (language === 'Python')
    return `import os\nimport httpx\n\nanswer = httpx.request(\n    ${quote(verb)},\n    ${quote(url)},\n    headers={"Authorization": f"Bearer {os.environ['WIGWAG_KEY']}"},${body === undefined ? '' : `\n    json=${python(body)},`}\n)\nanswer.raise_for_status()\nprint(answer.json())`;
  if (language === 'PHP')
    return `<?php\n$ch = curl_init(${single(url)});\ncurl_setopt_array($ch, [\n    CURLOPT_CUSTOMREQUEST => ${single(verb)},\n    CURLOPT_RETURNTRANSFER => true,\n    CURLOPT_HTTPHEADER => ['Authorization: Bearer ' . getenv('WIGWAG_KEY')${json ? ", 'Content-Type: application/json'" : ''}],${body === undefined ? '' : `\n    CURLOPT_POSTFIELDS => json_encode(${php(body)}),`}\n]);\nprint_r(json_decode(curl_exec($ch), true));`;
  const text = flat?.includes('`') ? quote(flat) : `\`${flat}\``;
  return `package main\n\nimport (\n\t"fmt"\n\t"io"\n\t"net/http"\n\t"os"${flat ? '\n\t"strings"' : ''}\n)\n\nfunc main() {\n\treq, err := http.NewRequest(${quote(verb)}, ${quote(url)}, ${flat ? `strings.NewReader(${text})` : 'nil'})\n\tif err != nil {\n\t\tpanic(err)\n\t}\n\treq.Header.Set("Authorization", "Bearer "+os.Getenv("WIGWAG_KEY"))${flat ? '\n\treq.Header.Set("Content-Type", "application/json")' : ''}\n\tanswer, err := http.DefaultClient.Do(req)\n\tif err != nil {\n\t\tpanic(err)\n\t}\n\tdefer answer.Body.Close()\n\tbody, _ := io.ReadAll(answer.Body)\n\tfmt.Println(answer.Status, string(body))\n}`;
};

type Schema = {
  $ref?: string;
  example?: unknown;
  type?: string | string[];
  properties?: Record<string, Schema>;
  required?: string[];
  items?: Schema;
  enum?: unknown[];
  anyOf?: Schema[];
  oneOf?: Schema[];
  allOf?: Schema[];
};
type Described = {
  paths: Record<
    string,
    Record<
      string,
      {
        operationId: string;
        summary: string;
        tags?: string[];
        requestBody?: { content: Record<string, { schema?: Schema; example?: unknown }> };
      }
    >
  >;
  components: { schemas: Record<string, Schema> };
};

/** Something that fits the description, with only what is needed. */
const sample = (s: Schema | undefined, all: Record<string, Schema>, depth = 0): unknown => {
  if (!s || depth > 5) return undefined;
  if (s.example !== undefined) return s.example;
  if (s.$ref) return s.$ref.endsWith('/Address') ? '6281200000001' : sample(all[s.$ref.split('/').at(-1)!], all, depth + 1);
  if (s.enum) return s.enum[0];
  if (s.allOf) return Object.assign({}, ...s.allOf.map((x) => sample(x, all, depth + 1)));
  if (s.oneOf ?? s.anyOf) return sample((s.oneOf ?? s.anyOf)![0], all, depth + 1);
  const type = Array.isArray(s.type) ? s.type[0] : s.type;
  if (s.properties) return Object.fromEntries((s.required ?? []).map((name) => [name, sample(s.properties![name], all, depth + 1)]));
  return type === 'string'
    ? 'text'
    : type === 'integer' || type === 'number'
      ? 1
      : type === 'boolean'
        ? true
        : type === 'array'
          ? [sample(s.items, all, depth + 1)]
          : {};
};

export const Api = () => {
  const [language, setLanguage] = createSignal<Language>((localStorage.getItem('wigwag.language') as Language) ?? 'curl');
  const [query, setQuery] = createSignal('');
  const [open, setOpen] = createSignal<string>();
  const [told] = createResource(async () => (await book()) as Described);
  const [all, setAll] = createSignal(false);
  const shown = () => (all() || query() ? found() : found().slice(0, 25));
  const every = createMemo(() =>
    Object.entries(told()?.paths ?? {}).flatMap(([path, verbs]) =>
      Object.entries(verbs).map(([verb, op]) => ({
        path,
        verb: verb.toUpperCase(),
        op,
        find: `${verb} ${path} ${op.operationId} ${op.summary}`.toLowerCase(),
      })),
    ),
  );
  /** Every word has to be there. The closest match is the operation with the fewest other words in its summary and address. */
  const found = createMemo(() => {
    const words = query().toLowerCase().split(/\s+/).filter(Boolean);
    const hits = every().filter((o) => words.every((w) => o.find.includes(w)));
    if (!words.length) return hits;
    const score = (o: (typeof hits)[number]) => {
      const end = o.path.toLowerCase().split('/').at(-1)!;
      return o.op.summary.length + o.path.length - (words.some((w) => end.startsWith(w)) ? 100 : 0);
    };
    return hits.sort((a, b) => score(a) - score(b));
  });
  const Code = (p: { of: Pick<Asked, 'verb' | 'path' | 'body'> }) => (
    <div class="code">
      <button type="button" class="icon" aria-label="Copy the code" onClick={() => copy(code(language(), p.of))}>
        <Icon name="copy" />
      </button>
      <pre>{code(language(), p.of)}</pre>
    </div>
  );
  return (
    <div class="page">
      <Head title="API" about="Everything this dashboard does, your program can do. Do it here once, then take the code.">
        <a class="btn" href="../v1/openapi.json" target="_blank" rel="noopener">
          <Icon name="down2" size={18} />
          OpenAPI file
        </a>
      </Head>
      <div class="views" role="group" aria-label="Language of the code">
        <For each={LANGUAGES}>
          {(l) => (
            <button
              type="button"
              aria-pressed={language() === l}
              onClick={() => (setLanguage(l), localStorage.setItem('wigwag.language', l))}
            >
              {l}
            </button>
          )}
        </For>
      </div>
      <section class="form">
        <h2>What you just did here</h2>
        <Show
          when={asked().length}
          fallback={<p class="quiet">Nothing yet. Send a message or open a chat, then come back: the request stands here with its code.</p>}
        >
          <ul class="rows">
            <For each={asked().slice(0, 15)}>
              {(a) => (
                <li>
                  <button
                    type="button"
                    class="cells req"
                    aria-expanded={open() === `a${a.n}`}
                    onClick={() => setOpen(open() === `a${a.n}` ? undefined : `a${a.n}`)}
                  >
                    <code class={`verb ${a.verb}`}>{a.verb}</code>
                    <code class="cut">{a.path}</code>
                    <span class={`small num ${a.status < 400 ? 'quiet' : 'bad'}`}>
                      {a.status || 'no answer'}, {a.ms} ms
                    </span>
                  </button>
                  <Show when={open() === `a${a.n}`}>
                    <Code of={a} />
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </section>
      <section class="form">
        <h2>All {every().length || ''} operations</h2>
        <label class="find">
          <Icon name="search" size={18} />
          <input
            type="search"
            placeholder="Search, for example: group invite"
            aria-label="Search the operations"
            onInput={(e) => setQuery(e.currentTarget.value.trim())}
          />
        </label>
        <ul class="rows">
          <For each={shown()} fallback={<li class="quiet">{told.loading ? 'Loading' : 'No operation has these words.'}</li>}>
            {(o) => {
              const key = `${o.verb} ${o.path}`;
              const body = () => sample(o.op.requestBody?.content['application/json']?.schema, told()!.components.schemas);
              return (
                <li>
                  <button
                    type="button"
                    class="cells req"
                    aria-expanded={open() === key}
                    onClick={() => setOpen(open() === key ? undefined : key)}
                  >
                    <code class={`verb ${o.verb}`}>{o.verb}</code>
                    <span class="what">
                      <span>{o.op.summary}</span>
                      <code class="cut quiet">{o.path}</code>
                    </span>
                  </button>
                  <Show when={open() === key}>
                    <Code of={{ verb: o.verb, path: o.path.replace('{device}', id() || 'shop'), body: body() }} />
                  </Show>
                </li>
              );
            }}
          </For>
        </ul>
        <Show when={shown().length < found().length}>
          <button type="button" class="btn" onClick={() => setAll(true)}>
            Show all {found().length}
          </button>
        </Show>
      </section>
    </div>
  );
};
