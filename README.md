<p align="center">
  <img src="docs/images/banner.svg" width="100%" alt="A carrier pigeon waves a signal flag that spells WIGWAG, and flags on far hills pass it on">
</p>

<p align="center">
  <a href="https://wigwag.tesarg.com"><b>Try it live</b></a> ·
  <a href="#switch-without-starting-over"><b>Switch</b></a> ·
  <a href="#what-you-can-build-with-it"><b>Features</b></a> ·
  <a href="#ai-agents"><b>AI agents</b></a> ·
  <a href="docs/comparison.md"><b>Comparison</b></a> ·
  <a href="docs/roadmap.md"><b>Roadmap</b></a> ·
  <a href="CONTRIBUTING.md"><b>Help build it</b></a>
</p>

# 10,000 messages. 100 crashes. 0 lost.

Wigwag is the most reliable WhatsApp gateway you can run yourself. Of nine, only Wigwag finishes a send after a crash. It is also the
lightest, and the first to answer after a start. We tried to break it:

| What we did to it | What it lost |
| --- | --- |
| Killed it 100 times while 10,000 messages went out | **0 messages.** Each went out under the id it was promised |
| Asked for each of 10,000 messages three times at the same moment, and killed it 20 times | **0 duplicates.** 30,000 requests became 10,000 messages |
| Broke 6,142 webhook calls on purpose and took the receiver away ten times | **0 events.** A repeat has the same id, so your app can tell |

[Repeat it on your machine](docs/comparison.md#we-tried-to-break-it). One line starts each test, on the practice numbers that come with Wigwag.

**Your gateway says OK, and your customer gets nothing?** Wigwag never says accepted before WhatsApp has answered. It follows each message
until somebody reads it, and gives you the reason when it fails. 100% of your messages are accounted for.

**You keep your numbers.** Those of GOWA, WuzAPI and Evolution Go move in without a new QR code. Your apps get REST, webhooks, live events
and MCP from a single Rust program.

We read the source of the eight other gateways and measured all nine on one machine:

| | Wigwag | The other eight |
| --- | --- | --- |
| The server dies during a send | **The message goes out** | Seven lose it, one marks it as failed |
| Memory at rest | **20 MB, the lightest** | 27 to 574 MB |
| First answer after a start | **0.48 s, the fastest** | 0.61 to 26.7 s |
| Moving in from another gateway | **No new QR code**, today from GOWA, WuzAPI and Evolution Go | A new QR code for every number |
| Testing without a phone | **Practice people who read, answer, stay silent or refuse** | None |
| Your app was offline | **The live stream goes on after the last event you saw** | The stream starts at now, or there is none |
| What runs beside it | **Nothing** | Up to PostgreSQL, Redis and a browser |

Every value, and how to measure it yourself, is in [the comparison](docs/comparison.md).

**Try it now.** [wigwag.tesarg.com](https://wigwag.tesarg.com) gives you a gateway of your own for an hour, with the whole API and [the dashboard](https://wigwag.tesarg.com/dashboard/). No account, no phone.

**Plug it into what you run.** [n8n](#n8n) for workflows, [Chatwoot](#chatwoot) for a team that answers together, [PostgreSQL](#a-copy-in-postgresql) for reports, an S3 bucket for files, and [AI agents](#ai-agents) over MCP.

<p align="center">
<picture>
  <source media="(max-width: 600px)" srcset="docs/images/journey-narrow.svg">
  <img src="docs/images/journey.svg" width="100%" alt="A message goes from queued to sending, accepted, delivered and read. After a power cut it goes on with the same id and arrives once">
</picture>
</p>

> [!NOTE]
> **Version 1.0, December 2026.** Every three hours our build connects to the live WhatsApp servers and makes its protocol tables from the
> WhatsApp Web of that moment, so Wigwag keeps up when WhatsApp changes.

## The faults people leave their gateway for, solved

We went through all 5,348 issues that people filed at the eight other gateways and build the answers into Wigwag, each with a test. These
are the ones that hurt most. The links are to people who ran into them.

| What goes wrong elsewhere | What Wigwag does |
| --- | --- |
| The API said OK, but nothing arrived. [1](https://github.com/evolution-foundation/evolution-api/issues/2404) [2](https://github.com/evolution-foundation/evolution-api/issues/2613) | A message is `queued`, `sending`, `accepted`, `delivered`, `read` or `failed` with a reason. It never says accepted before WhatsApp has answered. |
| The server restarts and messages are lost, or sent twice. | Messages are on disk before you get an answer. After a restart they go out again under the same id, and WhatsApp drops a repeat. |
| My webhook missed messages. [1](https://github.com/devlikeapro/waha/issues/671) | Events wait on disk and are tried again for hours. Each delivery has a log, and you can send them again. |
| The webhook of a picture has no picture in it. [1](https://github.com/evolution-foundation/evolution-api/issues/1803) [2](https://github.com/evolution-foundation/evolution-api/issues/2278) | The event has an address that opens the file. With `embed_files_mb` the file itself is in the event. |
| What we send ourselves never reaches the webhook, or nobody can tell a program from a person. [1](https://github.com/devlikeapro/waha/issues/426) [2](https://github.com/aldinokemal/go-whatsapp-web-multidevice/issues/91) | `message.sent` tells about each one, and `source` says whether a program, a Chatwoot agent or somebody on the phone wrote it. |
| "Waiting for this message", and the program never hears of it. [1](https://github.com/devlikeapro/waha/issues/554) | `message.unreadable` tells you at once. When the words arrive later, the normal event follows. |
| One message that cannot be read brings the whole server down. | A fault stays with its message, its number or its request. Everything else goes on, and `GET /v1/server/metrics` counts it. |
| After linking, the phone no longer rings for new messages. [1](https://github.com/evolution-foundation/evolution-api/issues/1734) [2](https://github.com/devlikeapro/waha/issues/28) | WhatsApp keeps a phone silent while a linked device shows as online. Wigwag stays offline until you ask for the opposite. |
| A number drops after some hours and stays away until somebody restarts it. [1](https://github.com/devlikeapro/waha/issues/1159) [2](https://github.com/rmyndharis/OpenWA/issues/1580) | Wigwag looks after every linked number. It checks whether WhatsApp can be reached, connects again, and shows the reason and the time of the next try. |
| After a logout no new QR code comes, and only deleting the session helps. [1](https://github.com/evolution-foundation/evolution-api/issues/271) [2](https://github.com/asternic/wuzapi/issues/133) | The device keeps its name, settings, webhooks and chats, and asks for a new code at once. |
| A session that was stopped starts again by itself. [1](https://github.com/devlikeapro/waha/issues/491) | `POST /v1/devices/{device}/stop` keeps the number linked and stopped, also after a restart. Messages wait until you start it. |
| WhatsApp logs the device out as unused, although it works every day. [1](https://github.com/devlikeapro/waha/issues/1584) | A linked device that never shows as online looks forgotten. Wigwag shows each number for a few seconds once a day. |
| It says connected, and nothing goes out or comes in. | `GET /v1/devices/{device}/health` says in words what is wrong and what to do. A number can also send itself a message every few hours, and without an answer Wigwag opens a new connection. |
| "Client outdated", and then waiting for a release. [1](https://github.com/aldinokemal/go-whatsapp-web-multidevice/issues/733) | Wigwag reads the version WhatsApp Web serves right now and reconnects by itself. |
| The phone scans the code, and then nothing, without a reason. [1](https://github.com/aldinokemal/go-whatsapp-web-multidevice/issues/457) [2](https://github.com/devlikeapro/waha/issues/1936) | The dashboard and the event `device.link_failed` say why no link came of it and what to do. |
| Logging out says it worked, and the phone goes on listing the device. [1](https://github.com/devlikeapro/waha/issues/2388) [2](https://github.com/rmyndharis/OpenWA/issues/993) | The answer has `still_on_phone`. It is true when WhatsApp did not confirm, and then it tells where to remove the device by hand. |
| A new number is refused with error 463. [1](https://github.com/aldinokemal/go-whatsapp-web-multidevice/issues/777) [2](https://github.com/devlikeapro/waha/issues/1904) | New chats are paced from the first message, and a number may start more of them the longer it has been linked. After a 463 it stops by itself and says until when. |
| The number is restricted, and nobody saw it coming. [1](https://github.com/devlikeapro/waha/issues/1536) [2](https://github.com/aldinokemal/go-whatsapp-web-multidevice/issues/628) | `GET /v1/devices/{device}/new-chat-limit` asks WhatsApp itself how many new chats are allowed, used and left, whether it has warned the number, and until when it refuses. |
| Links to YouTube, Shopee or X arrive without title and picture. [1](https://github.com/evolution-foundation/evolution-api/issues/2812) [2](https://github.com/devlikeapro/waha/issues/302) | Wigwag reads the page under a name these sites answer, sends the sharp picture, and reads a page once for a whole blast. |
| Messages from the API stay in a chat where messages should disappear. [1](https://github.com/aldinokemal/go-whatsapp-web-multidevice/issues/142) [2](https://github.com/asternic/wuzapi/issues/459) | What Wigwag sends follows the timer of the chat, also when somebody changes it on the phone. |
| The customer reads "Waiting for this message" and never gets the text. [1](https://github.com/evolution-foundation/evolution-api/issues/1548) [2](https://github.com/devlikeapro/waha/issues/1116) | A phone asks again for what it could not open. Wigwag keeps each sent message two weeks for that, also after a restart. |
| Changing gateway means asking every customer to scan again. | `wigwag move` brings the keys, chats, contacts, webhooks and logins here. |

## Try it without a phone

`--demo` starts the complete gateway with a pretend WhatsApp behind it.

```sh
docker run -d --name wigwag -p 127.0.0.1:3000:3000 -v wigwag:/data ghcr.io/blackshrub/wigwag --demo
docker logs wigwag            # shows a link that opens the dashboard
```

<details>
<summary>Without Docker</summary>

The [release page](https://github.com/blackshrub/wigwag/releases/latest) has the program for Linux on Intel, AMD and ARM. Unpack it and
start `./wigwag --demo`. Voice notes and video need `ffmpeg`.

</details>

<details>
<summary>Build it yourself</summary>

`docker build -t wigwag .` makes the image. For the program alone you need Rust 1.95 or later, CMake, a C++ compiler, and Node.js 22 or later for the dashboard. `ffmpeg` is only used to convert sound
and video.

```sh
git clone https://github.com/blackshrub/wigwag && cd wigwag
./scripts/build.sh            # or: ./scripts/build.sh quick
./target/release/wigwag --demo        # shows a link that opens the dashboard
```

</details>

Open the link from the log. It works once, within an hour; after that you
sign in with the API key.

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/dashboard-dark.webp">
  <img src="docs/images/dashboard.webp" width="100%" alt="The inbox of Wigwag. A chat is open, and next to it stands each step one message took">
</picture>
</p>

Everything you do there is a request you can copy as curl, TypeScript, Python, PHP or Go, on its API page. The same from a terminal:

```sh
KEY=$(docker exec wigwag cat /data/api-key)   # without Docker: KEY=$(cat data/api-key)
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

**With a real number**, leave out `--demo`, press "Link a number" in the dashboard and scan the code with WhatsApp under Linked devices. A
code to type and passkeys are there as well. For a program it is `GET /v1/devices/shop/qr`.

## Switch without starting over

A gateway keeps the keys of your numbers. `wigwag move` reads them from a copy, checks that it understands every one, and shows you what
would come along before it changes anything.

| Coming from | Numbers without a new QR code | Your app |
| --- | --- | --- |
| GOWA, with SQLite or PostgreSQL | Today | Change the address. All 146 of its paths answer here with the same fields |
| WuzAPI, with SQLite or PostgreSQL | Today | Tokens and webhook addresses stay. Its requests change to the paths of Wigwag |
| Evolution Go | Today | Tokens and webhook addresses stay. Its requests change to the paths of Wigwag |
| Evolution API, OpenWA, WAHA | After that, depending on the engine you use | Next |

```sh
wigwag move /path/to/gowa/storages --dry-run    # shows what would come along, changes nothing
wigwag move /path/to/gowa/storages              # then does it
```

Is the old gateway in PostgreSQL? Name the folder that holds its `.env`, or the database itself. Evolution Go has two, and so
has GOWA when `DB_KEYS_URI` is set. Wigwag only reads there.

```sh
PGPASSWORD=... wigwag move postgres://user@localhost:5432/evogo_auth postgres://user@localhost:5432/evogo_users --dry-run
```

<details>
<summary>With Docker</summary>

```sh
docker run --rm -it -v /path/to/gowa/storages:/gowa:ro -v wigwag-real:/data ghcr.io/blackshrub/wigwag move /gowa --dry-run
docker run --rm -it -v /path/to/gowa/storages:/gowa:ro -v wigwag-real:/data ghcr.io/blackshrub/wigwag move /gowa
docker run -d --name wigwag-real -p 127.0.0.1:3000:3000 -v wigwag-real:/data ghcr.io/blackshrub/wigwag
```

This uses its own volume, so the demo from above does not get mixed in. Remove that one first with `docker rm -f wigwag`.

</details>

Stop the old gateway first, and never run a number in both. Its folder stays as it was, but once Wigwag has used a number, going back
needs a new QR code, so begin with one number. What comes along:

- the keys of every number and the session of every conversation
- chats, contacts and message history
- webhooks with their secrets, logins and device names
- the connection of GOWA with Chatwoot

A move stops when the old gateway is newer than the versions we tested, or when keys cannot be read.

## Everything in one file

```sh
wigwag backup /backups          # numbers, messages, settings and files, sealed with a password
wigwag restore /backups/wigwag-2026-12-26-0400.tar.gz.age    # on a new server, without a new QR code
wigwag export                   # messages, chats and contacts as JSON Lines, for other programs
```

The gateway keeps running while a backup is made. For one every night, set `WIGWAG_BACKUP_PASSWORD` and let cron run the first line.
`wigwag restore <file> --look` opens a backup and checks all of it without changing anything.

A backup is an [age](https://age-encryption.org) file with a `tar.gz` inside, so you can open it without Wigwag too. What was still
waiting to go out when it was made is not sent by itself after a restore, because the old server may have sent it since. Every
conversation starts with new keys, so no phone takes a message for a repeat and drops it.

## The lightest of nine, and the first to answer

<p align="center"><picture><source media="(max-width: 600px)" srcset="docs/images/numbers-narrow.svg"><img src="docs/images/numbers.svg" width="100%" alt="Memory before a number is linked: Wigwag 20 MB, WuzAPI 27, waxum 31, GOWA 42, Evolution Go with PostgreSQL 90, WPPConnect Server 148, OpenWA 183, Evolution API with PostgreSQL and Redis 310, WAHA with its GOWS engine 528, WAHA as it comes 574"></picture></p>

Nine gateways, five starts each, on the same busy machine, each with the database it needs. Wigwag is ready 0.48 seconds after the start.
The slowest takes 27. Under load Wigwag answers more than 116,000 requests a second, 99 of 100 within 1.3 milliseconds, and stays at 21 MB. Every value and all features side by side
are in [docs/comparison.md](docs/comparison.md). Run it yourself with `bench/gateways/field.mjs`.

**The next step is our own storage engine.** In the trial it confirmed 27,043 writes per second, 2.6 times the best of four well-known
engines. It joins the gateway when it has passed every crash test. The trial is in [bench/storage](bench/storage/README.md).

## How it fits together

<p align="center">
<picture>
  <source media="(max-width: 600px)" srcset="docs/images/overview-narrow.svg">
  <img src="docs/images/overview.svg" width="100%" alt="Apps, GOWA clients, AI agents, live events and webhooks connect to one Wigwag program, which talks to WhatsApp as a linked device">
</picture>
</p>

## What you can build with it

265 operations. Each has a route under `/v1` and a line in the OpenAPI file, and 262 of them are tools for AI agents too.

| Area | What is in it |
| --- | --- |
| **Messages** (50) | Text, files, albums, voice notes, stickers, polls, quizzes, events, buttons, lists, carousels, live location, products. Edit, react, forward, star, pin, take back, count votes, search. Send to a phone number or to an `@username`. A location with your own picture. Typing shown before a message, for as long as you ask. Approve or refuse what a key wants to send |
| **Blasts and schedules** (14) | A CSV with `{{name}}` in the text, a preview before sending, a result for each person, a list of people who opted out. Repeats by day, week or month in your time zone. Sending hours for a number: first messages wait for the morning, answers go out at any time |
| **Rules and templates** (10) | Automatic replies by words, by kind of message (a voice note gets its own answer), hours and person, with a pause so two robots do not chat for ever |
| **Groups, communities, channels** (57) | Create, invite, approve, roles, settings. Channels with statistics and live updates |
| **Calls** (15) | Play a file, record both sides, or connect a voice program over a WebSocket |
| **Contacts, chats, labels** (43) | Notes and your own fields on people, which come with every event. Who is blocked, who is online. One person under all their ids. Everything about one person in one answer or erased, older messages from the phone, disappearing messages, unread, archive |
| **Webhooks and events** (10) | Signed deliveries with a log. Send them again one by one, or everything since a moment. A live stream over WebSocket or HTTP that continues where you left |
| **Devices and keys** (23) | QR, code or passkey. A proxy per device. Health in words and a test message to the number itself. API keys limited to devices, to kinds of work, in time, to some chats, to a number of messages a day and to hours |

**Why did this message not arrive?** `GET /v1/devices/{device}/messages/{id}/story` answers with every step and its time, what your webhooks
were told, and what you can do now.

**A customer links their own number.** `POST /v1/devices/{device}/link-page` gives you a link to send them. The page shows a QR code on a
computer and a code to type on a phone, and says so the moment the number is linked. It needs no key and shows nothing of your gateway. The
link works once, for a day and up to five codes, or for as long and as many as you choose.

**A customer asks for their data, or to be forgotten.** `contacts.export` hands over everything stored about one person. `contacts.erase`
removes it from the messages, the search index, the event log and the files.

The rest covers status updates, profile, privacy, catalogs, files and server metrics.

Files arrive in a form WhatsApp can show: WebP becomes JPEG, WebM becomes MP4, and any sound becomes a voice note with its waveform. A file is
converted and uploaded once, however many people get it.

**Only in Wigwag.** We read the routes and documents of GOWA, WAHA, Evolution API, Evolution Go, OpenWA, WuzAPI, WPPConnect and waxum
in December 2026. None of them has these:

- live location that starts, moves and stops, for couriers ([asked for at WAHA](https://github.com/devlikeapro/waha/issues/2203))
- your own data on a message, such as an order number, that comes back in every receipt ([WAHA](https://github.com/devlikeapro/waha/issues/557))
- notes on contacts ([WAHA](https://github.com/devlikeapro/waha/issues/1125))
- quizzes, and an opt-out list that blasts respect

## Webhooks

```sh
curl -X POST localhost:3000/v1/webhooks -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"url": "https://example.com/hook", "events": ["message.*", "device.logged_out"]}'
```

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

`X-Hub-Signature-256` signs the body the way GitHub does. `X-Webhook-Signature-256` signs the time and the body, so your receiver can refuse an
old one that is sent again. `X-Webhook-Request-Id` stays the same when a
delivery is repeated. A failed delivery is tried again after 5 seconds, then with longer waits of up to 8 hours.

Each webhook takes what it needs:

| Setting | What it does |
| --- | --- |
| `events` | Only these events. `message.*` means everything that starts with `message.`. Without a list you get all but `message.sent`, so a bot that answers everything never answers itself |
| `device` | One number. Leave it out for all of them |
| `chats` | Only these chats |
| `skip_direct`, `skip_groups`, `skip_channels`, `skip_statuses` | Leaves out chats with one person, groups, channels, or statuses |
| `kinds` | Only these kinds of message, such as `["text", "image"]` |
| `skip_own` | Leaves out what the number writes itself |
| `embed_files_mb` | Puts the file of a message into the event as base64, up to this size, so the receiver needs no second request |
| `headers` | Extra headers, for a receiver that wants a login |

`message.sent` tells you about every message a program or a Chatwoot agent sent, and `message` about the ones written on the phone. `source` says
which: `api`, `chatwoot` or `phone`. The first message of a chat has `new_chat: true`.

`message.pinned` tells you that somebody pinned or unpinned a message, with `pinned_message_id` and `pinned`. Call events have `state` and
`video`, and a call that was taken on the phone counts as answered.

## Chatwoot

Your team can answer from [Chatwoot](https://www.chatwoot.com). Open a number in the dashboard and choose **Connect Chatwoot**, or send
this:

```sh
curl -X PATCH localhost:3000/v1/devices/shop/chatwoot -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"url": "https://chat.example.com", "account_id": 1, "token": "your access token", "gateway": "https://whatsapp.example.com"}'
```

Wigwag makes the inbox and points it at `gateway`, the address where Chatwoot reaches this server. Chatwoot refuses addresses in a private
network unless its own setting `SAFE_FETCH_ALLOW_PRIVATE_NETWORK` is `true`.

- Every person and every group becomes one conversation, with files, replies, edits and deleted messages.
- What an agent writes goes out once, also when Chatwoot asks twice. When WhatsApp refuses it, the agent sees why at that message.
- The ticks of WhatsApp show up in Chatwoot.
- When Chatwoot is away, messages wait and arrive in order.
- `POST /v1/devices/shop/chatwoot/history` brings the messages of up to 365 days, with a line above each day.
- Contacts come with their name, number and picture, and keep up when those change. Brazilian, Mexican and Argentine numbers that are
  written in two ways stay one contact.
- Quotes, forwarded messages, missed calls, pinned messages and the ad a customer came from are all in the conversation.
- An answer marks the chat as read on the phone. When the number is offline, the agent gets a private note that the answer waits.
- When WhatsApp has ended the link of a number, that note can hold a link to link it again, and the agent hears when that worked. You turn
  this on, because everybody who reads the note can use it.
- You choose whether answers carry the name of the agent, links get a preview, and messages from the phone come in as private notes.
- In a group, agents read names instead of numbers, and `@Ana` in an answer mentions Ana on WhatsApp.
- An answer from the phone marks the conversation as read in Chatwoot.
- Every message webhook has `chatwoot.conversation_id`, so your bot knows which conversation it is in.

The `CHATWOOT_` settings of GOWA work here too, so an `.env` that you already have can stay as it is.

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

Add `limits` when you do not want to trust it with the whole number:

```json
{
  "name": "agent",
  "permissions": ["read", "send"],
  "limits": {
    "only_to": ["+62 812 0000 0001", "120363025246125486@g.us"],
    "messages_per_day": 50,
    "hours": { "timezone": "Asia/Jakarta", "days": [1, 2, 3, 4, 5], "from": "08:00", "until": "17:00" },
    "approval": true
  }
}
```

With `approval`, each message waits until a person looks at it. Your webhook gets `message.needs_approval`, `GET /v1/approvals` lists what
waits, and `approve` or `refuse` on the message decides. Such a key cannot approve its own messages, start blasts or make calls, and an agent
does not even see those tools.

## Settings

Everything has a default that is safe. Set these in the environment or in `settings.env` in the data folder.

| Setting | Default | What it does |
| --- | --- | --- |
| `WIGWAG_LISTEN` | `127.0.0.1:3000` | Address and port |
| `WIGWAG_BASE_PATH` | none | A path in front of every address, such as `/whatsapp`, for a server behind a proxy that shares its name |
| `WIGWAG_DATA` | `data` | The folder everything is kept in |
| `WIGWAG_WEBHOOK` | none | Where events go, more than one with commas between them |
| `WIGWAG_WEBHOOK_EVENTS` | all | Only these events |
| `WIGWAG_WEBHOOK_SECRET` | made at first start | Signs every webhook |
| `WIGWAG_BASIC_AUTH` | none | `name:password` logins, for programs that cannot send a key |
| `WIGWAG_NEW_CHATS_PER_MINUTE` | `6` | How fast a number may start new chats. 0 means no limit |
| `WIGWAG_NEW_CHATS_PER_DAY` | by age of the link | A fixed limit instead. 0 means no limit |
| `WIGWAG_MEDIA_HOSTS` | none | Hosts in your own network that files may come from |
| `WIGWAG_GUESTS` | `0` | With `--demo`: how many visitors may each get a device and key of their own for an hour, from `POST /v1/guests` |
| `WIGWAG_DEVICE_NAME` | `Wigwag` | The name phones show under Linked devices. A device can have its own, `name_on_phone` in its settings |
| `WIGWAG_PROXY` | none | A proxy for the connection to WhatsApp |
| `WIGWAG_KEEP_EVENTS_DAYS` | `30` | How long events and finished webhook deliveries stay. `0` means forever, here and below |
| `WIGWAG_KEEP_MESSAGES_DAYS` | `0` | How long messages stay. One that still has to go out is never removed |
| `WIGWAG_KEEP_FILES_DAYS` | as messages | How long a file stays after its last use. Templates, schedules, rules and blasts keep theirs |
| `WIGWAG_KEEP_CONTENT` | `yes` | With `no`, texts and files are erased ten minutes after a message was sent or received. Its id, chat and state stay |
| `WIGWAG_BACKUP_PASSWORD` | asked for | The password of `wigwag backup` and `wigwag restore`. Keep it outside this server too |
| `WIGWAG_THREADS` | up to 8 | Worker threads |
| `WIGWAG_LOG` | `wigwag=info,warn` | How much is logged |

There is no default password. The dashboard trades the key for a cookie that scripts cannot read and other sites cannot use. The API key is made at the first start and kept in a file that only you can read. Logs hold no phone
numbers and no message text.

### Files in a bucket

Files are kept in the data folder. Name a bucket and they go to Amazon S3, or to any server that speaks its language, such as
MinIO, Cloudflare R2, Backblaze B2 or SeaweedFS:

| Setting | What it is |
| --- | --- |
| `WIGWAG_S3_BUCKET` | The bucket. This one turns it on |
| `WIGWAG_S3_KEY_ID`, `WIGWAG_S3_SECRET` | The key that may read, write and delete there |
| `WIGWAG_S3_ENDPOINT` | The address of the server, such as `https://minio:9000`. Leave it out for Amazon |
| `WIGWAG_S3_REGION` | `us-east-1` when left out |
| `WIGWAG_S3_PREFIX` | A folder inside the bucket |

A file is on your disk first and in the bucket a moment later. The copy on the disk leaves a day after its last use and comes back when it
is needed. If the bucket does not answer, messages go on and the files wait. Files you have already go there at the first start, and what
you delete here is deleted there. `wigwag doctor` tries the bucket and says what is wrong with it. The `S3_` settings of GOWA work too, with
`MEDIA_STORAGE=s3`. A backup holds the files on the disk. Those in the bucket stay where they are.

### n8n

[`integrations/n8n`](integrations/n8n) has two nodes for n8n: one does everything the API can, the other starts a workflow when something
happens on WhatsApp. In n8n, open **Settings**, then **Community nodes**, and install
[`n8n-nodes-wigwag`](https://www.npmjs.com/package/n8n-nodes-wigwag).

### A copy in PostgreSQL

Wigwag keeps its data in its own folder. For reports you can have a live copy in PostgreSQL 12 or later, a second behind the gateway:

| Setting | What it is |
| --- | --- |
| `WIGWAG_POSTGRES` | The database, as `postgres://user:password@host:5432/database`. Add `?sslmode=verify-full` to insist on a trusted certificate |
| `WIGWAG_POSTGRES_SCHEMA` | `wigwag` when left out. Each gateway needs a schema of its own |

The tables are `messages`, `chats`, `contacts`, `calls`, `reactions`, `votes` and `devices`, with the names the API uses:

```sql
SELECT date_trunc('day', created_at) AS day, state, count(*)
FROM wigwag.messages WHERE from_me AND created_at > now() - interval '30 days'
GROUP BY day, state ORDER BY day;
```

Everything you have goes there at the first start. If PostgreSQL stops, messages go on and the changes wait. Read from these tables as much
as you like, but write to Wigwag: a change you make in PostgreSQL is lost when that row changes here. What you delete here is deleted there.
`wigwag.wigwag_copy` says when the last change arrived, and `wigwag doctor` says what is wrong when nothing does.

## What is not there yet

We would rather tell you here than let you find out later.

- **No program for Windows or macOS.** Docker runs it there.
- **PostgreSQL holds a copy only.** The data itself stays in the folder of the gateway, so two servers cannot share it.
- **No OAuth for agents.** They use a key.
- **No official Cloud API.** It is planned behind the same routes.

Every line of the comparison with the other gateways is in [docs/comparison.md](docs/comparison.md), also the ones where another one is ahead.

## What comes next

- `wigwag move` for Evolution API, OpenWA and WAHA
- Running beside your old gateway for a week, with a report of every difference
- Important messages through the official Cloud API while a number is restricted
- A login with your company account, for the API, the dashboard and agents

The complete list with its order is in [docs/roadmap.md](docs/roadmap.md), and the situations behind it are in [docs/scenarios.md](docs/scenarios.md).

## Help build it

Most gateways are hard to work on because every change needs a phone. Here the tests bring their own WhatsApp, so more than 130 tests cover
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
