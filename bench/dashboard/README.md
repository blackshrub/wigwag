# What the dashboard is built with

The same inbox in four ways: 400 chats, a thread of 600 messages, and the events of a busy gateway. `pnpm install && node run.mjs`
measures them in Chrome with a processor four times slower than this one. Each way has a browser of its own and all run side by side.

Middle of five rounds, 26 December 2026, on a server with other work on it:

| Way | Script, packed | Start | Open a chat | 1,000 states | 50 new messages | Search and back |
| --- | --- | --- | --- | --- | --- | --- |
| own | 1,018 B | 720.8 ms | 215.0 ms | 413.7 ms | 593.0 ms | 124.9 ms |
| Preact 11 with signals | 8,137 B | 835.8 ms | 343.0 ms | 473.2 ms | 1,835.5 ms | 225.9 ms |
| Solid 1.9 | 5,393 B | 762.4 ms | 243.0 ms | 358.8 ms | 631.0 ms | 145.7 ms |
| Svelte 5 | 15,914 B | 715.0 ms | 278.4 ms | 460.8 ms | 803.4 ms | 164.9 ms |

Solid is used. Our own 40 lines are 4 KB smaller and as fast, but they never let go of a part of the screen that is gone. An inbox that
stays open all day needs that, and with it our version would grow into what Solid is already.

Solid 2 is out, and its plugin for Vite is still a preview. It is the next thing to try here.
