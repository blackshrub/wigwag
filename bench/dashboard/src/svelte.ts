import { flushSync, mount } from 'svelte';
import App from './App.svelte';

const app = mount(App, { target: document.getElementById('app')! }) as unknown as Omit<Window['run'], 'state'> & { change: Window['run']['state'] };
window.run = { open: (c) => flushSync(() => app.open(c)), state: (i, s) => flushSync(() => app.change(i, s)), add: (m) => flushSync(() => app.add(m)), type: (t) => flushSync(() => app.type(t)) };
window.ready = true;
