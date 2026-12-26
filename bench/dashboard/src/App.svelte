<script lang="ts">
  import { type Chat, chats, clock, type Message, thread } from './data';
  class Live { m: Message; state = $state(''); constructor(m: Message) { this.m = m; this.state = m.state; } }
  const all: Chat[] = chats();
  let at = $state('c0'), find = $state(''), messages = $state.raw(thread('c0').map((m) => new Live(m)));
  let known = new Map(messages.map((l) => [l.m.id, l]));
  export function open(id: string) { at = id; messages = thread(id).map((m) => new Live(m)); known = new Map(messages.map((l) => [l.m.id, l])); }
  export function change(id: string, s: string) { known.get(id)!.state = s; }
  export function add(m: Message) { const l = new Live(m); known.set(m.id, l); messages = [...messages, l]; }
  export function type(t: string) { find = t; }
  const shown = $derived(all.filter((c) => c.name.includes(find)));
</script>
<main><nav><input bind:value={find} /><ul>{#each shown as c (c.id)}<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions --><li class={at === c.id ? 'row on' : 'row'} onclick={() => open(c.id)}><b>{c.name}</b><time>{clock(c.at)}</time><p>{c.last}</p>{#if c.unread > 0}<i>{c.unread}</i>{/if}</li>{/each}</ul></nav>
<ol>{#each messages as l (l.m.id)}<li class={l.m.mine ? 'mine' : 'theirs'}><p>{l.m.text}</p><time>{clock(l.m.at)}</time>{#if l.m.mine}<span class={l.state}>{l.state}</span>{/if}</li>{/each}</ol></main>
