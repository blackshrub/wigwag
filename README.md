<p align="center">
  <img src="docs/images/banner.svg" width="100%" alt="A carrier pigeon waves a signal flag that spells WIGWAG, and flags on far hills pass it on">
</p>

<p align="center">
  <a href="#try-it-without-a-phone"><b>Try it</b></a> ·
  <a href="#bring-your-gowa-numbers-along"><b>Move from GOWA</b></a> ·
  <a href="#what-you-can-build-with-it"><b>Features</b></a> ·
  <a href="#ai-agents"><b>AI agents</b></a> ·
  <a href="docs/comparison.md"><b>Comparison</b></a> ·
  <a href="docs/roadmap.md"><b>Roadmap</b></a> ·
  <a href="CONTRIBUTING.md"><b>Help build it</b></a>
</p>

Wigwag is a self-hosted WhatsApp gateway with a REST API, webhooks and MCP. Your app sends one HTTP request. Wigwag writes
the message to disk, sends it, and follows it until someone reads it. If WhatsApp refuses it, you get the reason.

It is a single Rust program with its data in a single folder. There is no database server, no Redis and no browser to look
after. Before a number is linked it uses 19 MB of memory.

**Coming from GOWA?** 138 of its 146 paths answer here with the same fields, and `wigwag move` brings your numbers along.

<p align="center">
<picture>
  <source media="(max-width: 600px)" srcset="docs/images/journey-narrow.svg">
  <img src="docs/images/journey.svg" width="100%" alt="A message goes from queued to sending, accepted, delivered and read. After a power cut it goes on with the same id and arrives once">
</picture>
</p>

> [!IMPORTANT]
> **Wigwag is new, and you should know what that means.** Every feature below runs in tests against a pretend WhatsApp. Every three
> hours our build connects to the real WhatsApp, without a number, to see that the protocol still matches. No real phone number has been
> linked yet. Use it today to build and test with `--demo`, or link a spare number and tell us what you see. Do not put your
> main business number on it yet.

## Why people look for another gateway

The links are to people who ran into it. What Wigwag does is tested against a pretend WhatsApp, as said above.

| What goes wrong | What Wigwag does |
| --- | --- |
| The API said OK, but nothing arrived. [1](https://github.com/evolution-foundation/evolution-api/issues/2404) [2](https://github.com/evolution-foundation/evolution-api/issues/2613) | A message is `queued`, `sending`, `accepted`, `delivered`, `read` or `failed` with a reason. It never says accepted before WhatsApp has answered. |
| The server restarts and messages are lost, or sent twice. | Messages are on disk before you get an answer. After a restart they go out again under the same id, and WhatsApp drops a repeat. |
| My webhook missed messages. [1](https://github.com/devlikeapro/waha/issues/671) | Events wait on disk and are tried again for hours. Each delivery has a log, and you can send them again. |
| "Client outdated", and then waiting for a release. [1](https://github.com/aldinokemal/go-whatsapp-web-multidevice/issues/733) | Wigwag reads the version WhatsApp Web serves right now and reconnects by itself. |
| A new number is refused with error 463. [1](https://github.com/aldinokemal/go-whatsapp-web-multidevice/issues/777) [2](https://github.com/devlikeapro/waha/issues/1904) | New chats are paced from the first message, and a number may start more of them the longer it has been linked. After a 463 it stops by itself and says until when. |
| Changing gateway means asking every customer to scan again. | `wigwag move` brings the keys, chats, contacts, webhooks and logins of GOWA here. |

## Try it without a phone

`--demo` starts the complete gateway with a pretend WhatsApp behind it.

```sh
git clone https://github.com/blackshrub/wigwag && cd wigwag
docker build -t wigwag .
docker run -d --name wigwag -p 127.0.0.1:3000:3000 -v wigwag:/data wigwag --demo
KEY=$(docker exec wigwag cat /data/api-key)
```

<details>
<summary>Without Docker</summary>

You need Rust 1.95 or later, CMake and a C++ compiler. `ffmpeg` is only used to convert sound and video.

```sh
git clone https://github.com/blackshrub/wigwag && cd wigwag
./scripts/build.sh            # or: ./scripts/build.sh quick
./target/release/wigwag --demo
KEY=$(cat data/api-key)       # in a second terminal
```

</details>

The first build compiles everything and takes a few minutes. Then add a device, link it and send something:

```sh
curl -X POST localhost:3000/v1/devices -H "Authorization: Bearer $KEY" \
  -H 'Content-Type: application/json' -d '{"id": "shop"}'

# With a real number you would scan this code. The pretend phone scans it by itself.
curl localhost:3000/v1/devices/shop/qr -H "Authorization: Bearer $KEY"

curl -X POST localhost:3000/v1/devices/shop/messages/text -H "Authorization: Bearer $KEY" \
  -H 'Content-Type: application/json' \
  -d '{"to": "6281200000001", "text": "Your order is ready.",
       "metadata": {"order": 1042}, "wait_seconds": 5}'
```

```json
{
  "id": "3EB0A5D14E9E1BF4493DBF",
  "state": "accepted",
  "chat": "6281200000001@s.whatsapp.net",
  "text": "Your order is ready.",
  "metadata": { "order": 1042 }
}
```

The answer above is shortened. Ask for the message again and `state` has moved on to `read`. Send to a number that ends in 463 to see how a
refused message looks. The full description of the API is on your own server at `/v1/openapi.json`.

**With a real number**, leave out `--demo`, add a device, and open `GET /v1/devices/shop/qr`. It returns a picture to scan
with WhatsApp under Linked devices. A code to type (`/pair-code`) and passkeys are there as well.

## Bring your GOWA numbers along

This is made to work without a new QR code. It was tried with made-up numbers, not yet with a real one, so begin with a spare number.

```sh
wigwag move /path/to/gowa/storages --dry-run    # shows what would come along, changes nothing
wigwag move /path/to/gowa/storages              # then does it
```

<details>
<summary>With Docker</summary>

```sh
docker run --rm -it -v /path/to/gowa/storages:/gowa:ro -v wigwag-real:/data wigwag move /gowa --dry-run
docker run --rm -it -v /path/to/gowa/storages:/gowa:ro -v wigwag-real:/data wigwag move /gowa
docker run -d --name wigwag-real -p 127.0.0.1:3000:3000 -v wigwag-real:/data wigwag
```

This uses its own volume, so the demo from above does not get mixed in. Remove that one first with `docker rm -f wigwag`.

</details>

It reads a copy of the files, so GOWA's own folder stays as it was. Stop GOWA first, and never run a number in both. Once Wigwag has used
a number, going back to GOWA needs a new QR code. It brings:

- the keys of every number and the session of every conversation
- chats, contacts and message history
- webhooks with their secrets, logins and device names

Your app keeps working too. **138 of GOWA's 146 paths answer here with GOWA's own fields**, and a test compares each one with
GOWA's OpenAPI file. The missing eight are for Chatwoot, and fields that describe GOWA's own Go process are left out. For most
apps the address is all that changes.

Wigwag counts the keys it cannot read before it moves anything. It stops when your GOWA is newer than the version it was tested with.

## The numbers

<p align="center"><img src="docs/images/numbers.svg" width="100%" alt="Wigwag against GOWA 10.9.0. Memory after start 19.4 against 42.4 MB, memory after the load 21.2 against 61.5 MB, ready after 127 against 191 ms, slowest 1% of requests 3.37 against 4.15 ms, requests per second 92,647 against 95,037"></p>

Both ran on the same busy machine, with no number linked and 64 connections asking for the list of devices. The start and the memory after it were
measured again later, when Wigwag had grown. GOWA answers slightly more requests per second. Sending is not measured yet, because that needs a linked number. Run it yourself with
`node bench/gateways/run.mjs`.

We are also building our own storage, which confirmed 27,043 writes per second where the best of four well-known engines reached 10,463.
It is not in the gateway yet. The trial, and the numbers where ours loses, are in [bench/storage](bench/storage/README.md).

## How it fits together

<p align="center">
<picture>
  <source media="(max-width: 600px)" srcset="docs/images/overview-narrow.svg">
  <img src="docs/images/overview.svg" width="100%" alt="Apps, GOWA clients, AI agents, live events and webhooks connect to one Wigwag program, which talks to WhatsApp as a linked device">
</picture>
</p>

## What you can build with it

240 operations, each with a route under `/v1`, a line in the OpenAPI file and a tool for agents.

| Area | What is in it |
| --- | --- |
| **Messages** (46) | Text, files, albums, voice notes, stickers, polls, quizzes, events, buttons, lists, carousels, live location, products. Edit, react, forward, star, pin, take back, count votes, search |
| **Blasts and schedules** (14) | A CSV with `{{name}}` in the text, a preview before sending, a result for each person, a list of people who opted out. Repeats by day, week or month in your time zone |
| **Rules and templates** (10) | Automatic replies by words, hours and person, with a pause so two robots do not chat for ever |
| **Groups, communities, channels** (57) | Create, invite, approve, roles, settings. Channels with statistics and live updates |
| **Calls** (15) | Play a file, record both sides, or connect a voice program over a WebSocket |
| **Contacts, chats, labels** (38) | Notes on people, older messages from the phone, disappearing messages, unread, archive |
| **Webhooks and events** (10) | Signed deliveries with a log and resend. A live stream over WebSocket or HTTP that continues where you left |
| **Devices and keys** (21) | QR, code or passkey. A proxy per device. API keys limited to devices, to kinds of work and in time |

The rest covers status updates, profile, privacy, catalogs, files and server metrics.

Files arrive in a form WhatsApp can show: WebP becomes JPEG, WebM becomes MP4, and any sound becomes a voice note with its waveform. A file is
converted and uploaded once, however many people get it.

**Asked for elsewhere, built here.** In December 2026 we read the routes and documents of GOWA, WAHA, Evolution API, Evolution Go,
OpenWA, WuzAPI, WPPConnect and Waxum, and did not find these in any of them:

- live location that starts, moves and stops, for couriers ([asked for at WAHA](https://github.com/devlikeapro/waha/issues/2203))
- your own data on a message, such as an order number, that comes back in every receipt ([WAHA](https://github.com/devlikeapro/waha/issues/557))
- notes on contacts ([WAHA](https://github.com/devlikeapro/waha/issues/1125))
- quizzes, and an opt-out list that blasts respect

## Webhooks

```sh
curl -X POST localhost:3000/v1/webhooks -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"url": "https://example.com/hook", "events": ["message.*", "device.logged_out"]}'
```

The payload has the same form as GOWA's, so an existing receiver keeps working:

```json
{
  "event": "message.ack",
  "device_id": "shop",
  "timestamp": "2026-12-25T17:02:58Z",
  "payload": {
    "ids": ["3EB0A5D14E9E1BF4493DBF"],
    "chat_id": "6281200000001@s.whatsapp.net",
    "receipt_type": "read"
  }
}
```

`X-Hub-Signature-256` signs the body the way GOWA does. `X-Webhook-Signature-256` signs the time and the body, so your receiver can refuse an
old one that is sent again. `X-Webhook-Request-Id` stays the same when a
delivery is repeated. A failed delivery is tried again after 5 seconds, then with longer waits of up to 8 hours.

## AI agents

Wigwag is an MCP server. Point any MCP client at it:

```json
{
  "mcpServers": {
    "wigwag": {
      "url": "http://localhost:3000/mcp",
      "headers": { "Authorization": "Bearer YOUR_KEY" }
    }
  }
}
```

An agent does not have to get your main key. This one can read and send on a single device, and nothing else:

```sh
curl -X POST localhost:3000/v1/keys -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"name": "agent", "permissions": ["read", "send"], "devices": ["shop"]}'
```

## Settings

Everything has a default that is safe. Set these in the environment or in `settings.env` in the data folder.

| Setting | Default | What it does |
| --- | --- | --- |
| `WIGWAG_LISTEN` | `127.0.0.1:3000` | Address and port |
| `WIGWAG_DATA` | `data` | The folder everything is kept in |
| `WIGWAG_WEBHOOK` | none | Where events go, more than one with commas between them |
| `WIGWAG_WEBHOOK_EVENTS` | all | Only these events |
| `WIGWAG_WEBHOOK_SECRET` | made at first start | Signs every webhook |
| `WIGWAG_BASIC_AUTH` | none | `name:password` logins, for GOWA clients |
| `WIGWAG_NEW_CHATS_PER_MINUTE` | `6` | How fast a number may start new chats |
| `WIGWAG_NEW_CHATS_PER_DAY` | by age of the link | A fixed limit instead |
| `WIGWAG_MEDIA_HOSTS` | none | Hosts in your own network that files may come from |
| `WIGWAG_PROXY` | none | A proxy for the connection to WhatsApp |
| `WIGWAG_THREADS` | up to 8 | Worker threads |
| `WIGWAG_LOG` | `wigwag=info,warn` | How much is logged |

There is no default password. The API key is made at the first start and kept in a file that only you can read. Logs hold no phone
numbers and no message text.

## What is not there yet

We would rather tell you here than let you find out later.

- **No dashboard.** Everything goes through the API, for now.
- **No ready image or program files.** You build it yourself with the commands above.
- **No Chatwoot, S3, PostgreSQL, n8n node or OAuth for agents.**
- **No official Cloud API.** It is planned behind the same routes.

If you need one of these today, or years of use by many people, [GOWA](https://github.com/aldinokemal/go-whatsapp-web-multidevice)
is a good gateway and we measure ourselves against it. The honest list, line by line, is in [docs/comparison.md](docs/comparison.md).

## What comes next

- A dashboard with an inbox for people who never see the API
- `wigwag move` for WuzAPI, Evolution, OpenWA and WAHA
- Running beside your old gateway for a week, with a report of every difference
- Important messages through the official Cloud API while a number is restricted
- Approval by a person before an agent's message goes out

The complete list with its order is in [docs/roadmap.md](docs/roadmap.md), and the situations behind it are in [docs/scenarios.md](docs/scenarios.md).

## Help build it

Most gateways are hard to work on because every change needs a phone. Here the pretend WhatsApp runs inside the tests, so more than 60 tests cover
links, messages, calls and crashes on a laptop with no number at all. [CONTRIBUTING.md](CONTRIBUTING.md) has a list of good places to
start.

Questions and ideas are welcome in the [issues](https://github.com/blackshrub/wigwag/issues). If you maintain another gateway, the protocol tables, the benchmarks and the storage engine are here to take. They are MIT.

## Common questions

**Can my number be banned?**
Yes, that can happen with every program that links as a device, this one too. It breaks WhatsApp's terms. Write only to people who
expect it, start slowly with a new number, and use the official Cloud API for anything your business cannot lose. Wigwag paces new
chats and stops them when WhatsApp restricts a number. It has no tricks for hiding automation and will not get any.

**Which WhatsApp library is inside?**
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust), kept in `vendor/` with our changes. The protocol tables are renewed from the live
WhatsApp Web.

**Why the name?**
A wigwag is a message sent by waving one flag. The US Army Signal Corps used it in the 1860s, and flags on hilltops passed the
words on. The pigeon in the picture waves the word WIGWAG in the code of 1864: a wave to its right is a 1, to its left a 2.

## Licence

[MIT](LICENSE). The licences of the libraries in `vendor/` are next to them.

Wigwag is not made or approved by WhatsApp or Meta. WhatsApp is their trademark.
