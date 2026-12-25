# Wigwag against GOWA

GOWA ([aldinokemal/go-whatsapp-web-multidevice](https://github.com/aldinokemal/go-whatsapp-web-multidevice)) is our benchmark.
Wigwag is ready for a first release when every line below reads "ahead" or "level", with a test or a measurement behind it.
Compared with v10.9.0 of 24 December 2026, commit 88ccf69.

States: **ahead** and **level** are shown by a test or a number. **behind** means GOWA has it and Wigwag does not, or not yet.

## Reliability

| Part | GOWA | Wigwag | State |
| --- | --- | --- | --- |
| Immediate send | Tries once while the request waits. Its status is the answer of that request | Stored on disk first, then sent, resent after a lost answer under the same message id | ahead (fake WhatsApp only) |
| Failed webhook | 5 tries within 65 seconds, kept in memory, lost when the process stops ([its docs](https://github.com/aldinokemal/go-whatsapp-web-multidevice/blob/main/docs/webhook-payload.md)) | Kept on disk with the event, waits of 5 seconds up to 8 hours, survives a restart | ahead |
| Repeated request | Idempotency key for REST sends, 24 hours in memory, then the message history | Key stored with the message | level |
| WhatsApp refuses an old version | Wait for a GOWA release | Reads the live version and reconnects by itself | ahead (fake WhatsApp only) |
| Protocol tables | From the whatsmeow library | Made from the live WhatsApp Web by `scripts/protocol-tables.mjs`, last from 2.3000.1060759078 | ahead, renewed every three hours, no linked number yet |
| Pacing | Opt-in daily limits per device, 429 when over the limit | New chats paced by default, per minute and per day. The daily limit grows with the age of the link, and the message waits in the queue | ahead (fake WhatsApp only) |
| Real number in use | Years, many users | None linked yet | behind |

## Speed

Measured on 25 December 2026 with `bench/gateways/run.mjs`: both on the same machine (64 cores, most of them busy with
other work at that moment, which slows both), no number linked, five rounds, middle value. Wigwag was built without full link-time optimization. The load is `GET /devices` with a login, from 64 connections.
Wigwag's memory after start, ready time and program size were measured again after calls were added, by starting it five times. The load
was not repeated then.

| Part | GOWA | Wigwag | State |
| --- | --- | --- | --- |
| Requests per second | 95,037 | 92,647 | level |
| Slowest 1% of requests | 4.15 ms | 3.37 ms | ahead |
| Memory after start | 42.4 MB | 19.4 MB | ahead |
| Memory after the load | 61.5 MB | 21.2 MB | ahead |
| Ready after start | 191 ms | 127 ms | ahead |
| Program size | 44.5 MB | 43.8 MB | ahead |
| Sending, receiving and media | not measured | not measured | needs a linked number |

The first run of this comparison went to GOWA: 82,599 requests per second against its 99,872, and 48 ms for the slowest 1% against 2.97 ms.
Two things were wrong on our side. Small reads were handed to another thread, and 64 threads opened the database at the same moment.

The measurement also caught a third fault, when Wigwag went from 15 to 117 operations: every new connection copied and rebuilt all routes,
which took the slowest 1% to 81 ms and the memory after the load to 123 MB. The routes are now built once.

A fourth fault came with the growth to 210 operations: the start took 359 ms, the memory 31.6 MB and the program 46.7 MB. Each of 35
statements that make the tables waited for the disk by itself. Five HTTPS clients each read all certificates of the system. The API
description was built at every start, also when nobody asked for it. All three are fixed, and protocol code that waits for the network
is now built for size.

## API

GOWA's OpenAPI file has 146 operations, listed in [parity.md](parity.md). Wigwag has its own routes under `/v1`, and each one is also
an MCP tool and a line in `/v1/openapi.json`. "fake WhatsApp only" means a test calls every operation, but not with a real number.

A GOWA client can switch by changing the address: 138 of the 146 paths answer in Wigwag with GOWA's own fields. The test in
`tests/it/gowa.rs` calls each of them and compares the answer with GOWA's OpenAPI file. The other 8 are for Chatwoot. Fields that describe a Go program, such as the number of goroutines, are left out.

| Area | GOWA operations | Wigwag | State |
| --- | --- | --- | --- |
| Health, app, metrics | 4 | 5, with memory, folders, queue and send counts per device for Prometheus | level |
| Devices | 20 | 16, with a proxy per device, passkey linking and a webhook per device | level (fake WhatsApp only) |
| Send | 26 | 24 kinds of message and one general route | ahead (fake WhatsApp only) |
| Schedules and blasts | part of Send | 17, with a preview, a result for each person and a list of people who opted out | ahead (fake WhatsApp only) |
| Webhooks and events | part of Devices | 10, with a log of every delivery, resend, and a stream that continues where it stopped | ahead |
| Automatic replies, templates, device settings | part of Devices | 12 | ahead (fake WhatsApp only) |
| Message actions | 13 | 21, with votes, answers to events, forward, cancel, vote counts, file download and search by words | fake WhatsApp only |
| User, contacts, privacy, business | 19 | 30, with notes, catalogs and orders | fake WhatsApp only |
| Chats, labels, quick replies | 14 | 23, with older messages from the phone | fake WhatsApp only |
| Status updates | part of Send | 6, with an audience for each update | ahead (fake WhatsApp only) |
| Groups and communities | 22 | 34 | fake WhatsApp only |
| Channels | 13 | 24, with the directory, counts and live updates that are renewed by themselves | fake WhatsApp only |
| Calls | 10 | 15, with mute, hanging up after a file, and sound in pieces of any length for voice programs | level (fake WhatsApp only) |
| Chatwoot | 8 | 0 | behind |
| Files and API keys | none | 5 | ahead |
| Status of one message by id | none | `/v1/devices/{device}/messages/{id}` | ahead |
| Live events | WebSocket only | WebSocket and plain HTTP on `/v1/events`, both with replay | ahead |

## Files

Every kind of message takes its file as a link, base64, a form upload or the id of a stored file. A file WhatsApp cannot show is converted:
WebP pictures to JPEG, WebM and GIF to MP4, any sound to a voice note with its waveform, and pictures or clips to stickers. The
original is stored once, and one conversion and one upload serve everyone who gets it. Links to addresses inside the own network are
refused, except for hosts named in `WIGWAG_MEDIA_HOSTS`.

What the tests show: 16 real files reach the fake WhatsApp in the right format, and 27 messages built for the real protocol read back
the same. What they do not show is a phone that receives them. That needs a linked number. Channels take files
without encryption. The library has no such upload, so Wigwag has its own, and no real channel has received one yet.

## Calls

A call plays a file or a test tone, or carries the voice and pictures of a client on a WebSocket. Both sides can be recorded as a stereo
WAV file. One device is in one call at a time. A device behind a proxy cannot call, because the sound does not go through the proxy.

The tests show that every sample a client sends comes back from the fake WhatsApp in order, and that recordings hold both sides. No call
with a real phone was made yet.

## Beyond the routes

GOWA has these and Wigwag does not yet: dashboard, OAuth for the MCP server, media storage on S3, PostgreSQL, base path, an n8n node, Docker images for ARM and AMD64. All of them are **behind** today and on the list to build.
