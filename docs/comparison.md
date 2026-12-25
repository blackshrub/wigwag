# Kabar against GOWA

GOWA ([aldinokemal/go-whatsapp-web-multidevice](https://github.com/aldinokemal/go-whatsapp-web-multidevice)) is our benchmark.
Kabar is ready for a first release when every line below reads "ahead" or "level", with a test or a measurement behind it.
Compared with v10.9.0 of 24 December 2026, commit 88ccf69.

States: **ahead** and **level** are shown by a test or a number. **behind** means GOWA has it and Kabar does not, or not yet.

## Reliability

| Part | GOWA | Kabar | State |
| --- | --- | --- | --- |
| Immediate send | Tries once while the request waits. Its status is the answer of that request | Stored on disk first, then sent, resent after a lost answer under the same message id | ahead (fake WhatsApp only) |
| Failed webhook | 5 tries within 65 seconds, kept in memory, lost when the process stops ([its docs](https://github.com/aldinokemal/go-whatsapp-web-multidevice/blob/main/docs/webhook-payload.md)) | Kept on disk with the event, waits of 5 seconds up to 8 hours, survives a restart | ahead |
| Repeated request | Idempotency key for REST sends, 24 hours in memory, then the message history | Key stored with the message | level |
| WhatsApp refuses an old version | Wait for a GOWA release | Reads the live version and reconnects by itself | ahead (fake WhatsApp only) |
| Protocol tables | From the whatsmeow library | Made from the live WhatsApp Web by `scripts/protocol-tables.mjs`, last from 2.3000.1060759078 | ahead, renewed every three hours, no linked number yet |
| Pacing | Opt-in daily limits per device, 429 when over the limit | New chats paced by default, the message waits in the queue. No daily limits yet | behind |
| Real number in use | Years, many users | None linked yet | behind |

## Speed

Measured on 25 December 2026 with `bench/gateways/run.mjs`: both on the same machine (64 cores, in use by other work), no number linked,
five rounds, middle value. The load is `GET /devices` with a login, from 64 connections.

| Part | GOWA | Kabar | State |
| --- | --- | --- | --- |
| Requests per second | 96,123 | 101,326 | ahead |
| Slowest 1% of requests | 3.11 ms | 1.50 ms | ahead |
| Memory after start | 42.8 MB | 16.9 MB | ahead |
| Memory after the load | 61.0 MB | 19.6 MB | ahead |
| Ready after start | 180 ms | 177 ms | level |
| Program size | 44.5 MB | 34.6 MB | ahead |
| Sending, receiving and media | not measured | not measured | needs a linked number |

The first run of this comparison went to GOWA: 82,599 requests per second against its 99,872, and 48 ms for the slowest 1% against 2.97 ms.
Two things were wrong on our side. Small reads were handed to another thread, and 64 threads opened the database at the same moment.

The measurement also caught a third fault, when Kabar went from 15 to 117 operations: every new connection copied and rebuilt all routes,
which took the slowest 1% to 81 ms and the memory after the load to 123 MB. The routes are now built once.

## API

GOWA's OpenAPI file has 146 operations, listed in [parity.md](parity.md). Kabar has its own routes under `/v1`, and each one is also
an MCP tool and a line in `/v1/openapi.json`. GOWA's own paths answer in Kabar for devices and text messages only, so a GOWA client that
uses more than that cannot switch yet. "fake WhatsApp only" means a test calls every operation, but not with a real number.

| Area | GOWA operations | Kabar | State |
| --- | --- | --- | --- |
| Health, app, metrics | 4 | 1 | behind |
| Devices | 20 | 7 | behind |
| Send | 26 | 1 (text) | behind |
| Message actions | 13 | 13 | fake WhatsApp only |
| User and contacts | 19 | 20 | fake WhatsApp only |
| Chats, labels, quick replies | 14 | 20 | fake WhatsApp only |
| Groups and communities | 22 | 34 | fake WhatsApp only |
| Channels | 13 | 18 | fake WhatsApp only |
| Calls | 10 | 0 | behind |
| Chatwoot | 5 | 0 | behind |
| Files and API keys | none | 4 | ahead |
| Message status by id, message list by state | none | `/v1/messages` | ahead |
| Event stream over plain HTTP | WebSocket only | `/v1/events` | level |

## Beyond the routes

GOWA has these and Kabar does not yet: dashboard, scheduled and repeating sends, CSV blast, OAuth for the MCP server, voice and video
calls, per-device webhooks and proxy, webhook event and chat filters per device, media storage on disk or S3, stickers and media
compression, status updates, interactive messages, auto reply, auto read, call rejection, full history sync, PostgreSQL, Prometheus
metrics, base path, an n8n node, Docker images for ARM and AMD64. All of them are **behind** today and on the list to build.
