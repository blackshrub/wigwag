# Wigwag beside the other gateways

Nine self-hosted WhatsApp gateways on one page. Wigwag is the newest: its first version is from December 2026. The facts about the
others were read in their source code on 25 and 26 December 2026, and the numbers were measured by us on one machine with a script you
can run. Something wrong or out of date? Open an issue and it gets corrected.

## Only in Wigwag

We looked for these in the source of the other eight and did not find them.

1. **Numbers move in without a new QR code.** `wigwag move` reads the folder of another gateway and takes over its keys, chats, contacts,
   webhooks and logins. Which gateways that covers today is in the [README](../README.md#switch-without-starting-over).
2. **A plain send survives a crash.** The message is on disk before you get an answer, and after a restart it goes out by itself under the
   same id. WhatsApp drops a repeat. The others hand the message to WhatsApp while your request waits. OpenWA also writes it down first,
   and marks it as failed after a crash.
3. **Numbers to test with.** `wigwag --demo` has people who read, answer, stay silent, are switched off or refuse. You can build and test
   an app without a phone.
4. **A live stream that continues where you left.** Say which event you saw last and you get everything after it, over WebSocket or plain
   HTTP, without a message broker beside it.
5. **New chats are paced from the first start.** The limit grows with the age of the link, and a message over the limit waits in the
   queue. OpenWA, GOWA and waxum have limits that you turn on, and a message over the limit is refused.
6. **Your own order number on a message.** What you add to a send comes back in every event about it.
7. **A live location** that you start, move and stop through the API.

## Measured

Five starts of each gateway on an empty folder, middle value, on the same busy machine with 64 cores. Each one ran from its own image with the
settings of its quick start, together with the database it needs. No number was linked. Memory grows with the chats of the numbers you link.

| Gateway | Memory at rest | With one browser open | First answer after | Download |
| --- | ---: | ---: | ---: | ---: |
| **Wigwag** | **22 MB** | none needed | **0.46 s** | 103 MB |
| WuzAPI | 27 MB | none needed | 0.61 s | 243 MB |
| waxum | 31 MB | none needed | 0.59 s | 80 MB |
| GOWA | 42 MB | none needed | 0.64 s | 101 MB |
| Evolution Go with PostgreSQL | 90 MB | none needed | 5.2 s | 206 MB |
| WPPConnect Server | 148 MB | 489 MB | 2.2 s | 1,080 MB |
| OpenWA | 183 MB | not measured | 4.6 s | 597 MB |
| Evolution API with PostgreSQL and Redis | 310 MB | none needed | 26.7 s | 679 MB |
| WAHA, engine GOWS | 528 MB | none needed | 7.8 s | 757 MB |
| WAHA as it comes | 574 MB | 939 MB | 7.4 s | 1,070 MB |

- The first answer is the list of devices, asked with a login. The two Evolution gateways refuse every request with
  `503 LICENSE_REQUIRED` until the server is registered online, so for them that refusal is the first answer.
- Memory is the share of every process the gateway needs, 20 seconds after the first answer. Pages that two processes use count once.
- The browser of WAHA and WPPConnect could not load WhatsApp Web, because the test network has no way out. Their real figure is higher.
  OpenWA's browser did not start without internet, so there is no figure.
- waxum ran with SQLite and without NATS, its lightest way.
- The download is the compressed image with its database. waxum and GOWA are smaller than Wigwag here.

Repeat it with [`bench/gateways/field.mjs`](../bench/gateways/field.mjs). Every single value is in
[`field.json`](../bench/gateways/field.json).

## Side by side

| | Wigwag | OpenWA | Evolution API | WAHA | GOWA | WuzAPI | WPPConnect Server | Evolution Go | waxum |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Version | 0.1 | 0.42 | 2.4 | 2026.11 | 10.9 | 1.1 | 2.10 | 0.7 | 0.19 |
| On GitHub since | 2026 | 2026 | 2023 | 2020 | 2022 | 2022 | 2021 | 2026 | 2025 |
| Stars | new | 18,069 | 10,423 | 8,164 | 5,354 | 1,088 | 1,075 | 1,028 | 160 |
| Written in | Rust | TypeScript | TypeScript | TypeScript | Go | Go | TypeScript | Go | Rust |
| Runs beside it | nothing | a browser, or none with the other engine | PostgreSQL or MySQL, Redis | a browser, or none with other engines | nothing | nothing | a browser | PostgreSQL | nothing |
| Works without registering online | yes | yes | no | yes | yes | yes | yes | no | yes |
| A plain send after a crash | goes out | marked failed | lost | lost | lost | lost | lost | lost | lost |
| Limit on new chats | on by default, waits | setting, refuses | no | no | setting, refuses | no | no | no | setting, refuses |
| Send with an idempotency key | yes | yes | no | no | yes | no | no | no | no |
| Failed webhook | tries for hours, on disk | tries again, on disk | 10 tries, in memory | 15 tries, in memory | 5 tries, in memory | 2 tries, then a file or queue | 3 tries, in memory | 5 tries, in memory | list of failures on disk |
| Signed webhooks | yes | yes | JWT in a header | yes | yes | yes | no | no | yes |
| Live events | WebSocket and HTTP, continue after any event | WebSocket | WebSocket | WebSocket | WebSocket | no | WebSocket | WebSocket | HTTP |
| Tools for AI agents (MCP) | 251 | yes | no | yes | yes, with OAuth | no | no | no | no |
| API keys limited to devices | yes, also by kind of work and time | yes, also by chat, address and time | one per device | yes | for MCP | one per device | one per device | one per device | one per device |
| Voice and video calls | yes | no | rings only | no | yes | no | no | no | yes |
| Blasts with a result for each person | yes | bulk send | no | no | yes | no | no | no | yes |
| Test numbers without a phone | yes | no | no | no | no | no | no | no | no |
| Moves numbers in without a QR code | yes | no | no | no | no | no | no | no | only from waxum |
| Dashboard | yes | yes | yes | yes | yes | yes | no | yes | yes |
| PostgreSQL | a live copy for reports, the data stays in one folder | yes | yes | yes | yes | yes | no | yes | yes |
| Files on S3 | yes | yes | yes | yes | yes | yes | yes | yes | recordings |
| Chatwoot | yes | yes | yes | yes | yes | no | yes | no | no |
| Official Cloud API too | not yet | no | yes | no | no | no | no | no | yes |
| Ready-made image | yes, also for ARM | yes | yes | yes | yes | yes | yes | yes | yes |
| Licence | MIT | MIT | Apache 2.0 with conditions | Apache 2.0 | MIT | MIT | Apache 2.0 | Apache 2.0 with conditions | MIT |

The rows with "not yet" are on the [roadmap](roadmap.md). If you need one of them this week, OpenWA has the broadest set of the eight.

## How Wigwag keeps up with WhatsApp

WhatsApp changes its web client every few days. A gateway with old tables or an old version number stops connecting until its library is
updated. Wigwag reads the version WhatsApp Web serves at that moment and reconnects by itself. Every three hours a program connects to the
live WhatsApp servers, builds the protocol tables from the live WhatsApp Web, runs all tests on them, and puts new tables in this
repository when they pass.

## Under load

Measured on 25 December 2026 against GOWA 10.9, the most direct match in design, with [`bench/gateways/run.mjs`](../bench/gateways/run.mjs):
`GET /devices` with a login from 64 connections, five rounds, middle value.

| | GOWA | Wigwag |
| --- | ---: | ---: |
| Requests per second | 95,037 | 92,647 |
| Slowest 1% of requests | 4.15 ms | 3.37 ms |
| Memory after the load | 61.5 MB | 21.2 MB |

The two answer about equally fast. Measuring has caught four faults of our own so far: small reads were handed to another thread, 64
threads opened the database at once, every connection rebuilt all routes, and each table waited for the disk by itself at the start. All
four are fixed.

## Coming from GOWA

All 146 paths in GOWA's OpenAPI file answer in Wigwag with GOWA's own fields, and a test compares each answer with that file. The full
list is in [parity.md](parity.md).

## Where the facts come from

Versions read: OpenWA e16fa52, Evolution API 43079e4, WAHA 985aa2d, GOWA 10.9.0 (88ccf69), WuzAPI a44a408, WPPConnect Server 00a0e57,
Evolution Go 80d7c72, waxum cc08112. Stars are from 26 December 2026.

- OpenWA: `docs/06-api-specification.md` (delivery state, idempotency, keys), `.env.example` (`SEND_PACING_*`, off by default),
  `src/modules/message/pending-message-reaper.service.ts` (a send after a crash), `docs/24-mcp-integration.md`,
  `src/modules/events/redis-io.adapter.ts` (no replay).
- Evolution API: `README.md` (`LICENSE_REQUIRED`), `env.example` (`WEBHOOK_RETRY_*`), `webhook.controller.ts` (tries and `jwt_key`),
  `whatsapp.baileys.service.ts` (`offerCall`).
- WAHA: `src/structures/webhooks.config.dto.ts` (tries), `src/api/apikeys.controller.ts`, `src/api/calls.controller.ts` (reject only).
- GOWA: `docs/webhook-payload.md` (tries), its OpenAPI file.
- WuzAPI: `README.md` (`WEBHOOK_RETRY_*`), `routes.go`.
- WPPConnect Server: `.env.example` (`WEBHOOK_RETRY_ATTEMPTS`), `package.json`.
- Evolution Go: `README.md` (`LICENSE_REQUIRED`), `pkg/events/webhook/webhook_producer.go` (5 tries, 30 seconds apart).
- waxum: `README.md`, `src/db/webhook_dlq.rs`, `src/api/shared/store/handlers.rs` (live events).
