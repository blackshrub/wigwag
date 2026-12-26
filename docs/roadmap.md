# Roadmap

Ticked means built and covered by a test. The order is the order of work. Reasons are in [scenarios.md](scenarios.md),
how Wigwag stands beside the other gateways is in [comparison.md](comparison.md).

## Moving here without risk

- [x] Every GOWA path answers
- [x] `wigwag move` for GOWA with SQLite: numbers without a new QR code, history, contacts, webhooks, logins
- [ ] The diary of a moved number in daily use, with every step and what happened
- [x] `wigwag move` for WuzAPI with SQLite: numbers without a new QR code, history, contacts, webhooks, tokens
- [x] `wigwag move` for GOWA with PostgreSQL, also with its keys in a database of their own, and its text messages for later
- [x] `wigwag move` for WuzAPI with PostgreSQL
- [x] `wigwag move` for Evolution Go: numbers without a new QR code, contacts, webhooks, tokens, proxies
- [ ] Baileys keys: Evolution API, OpenWA and WAHA
- [ ] One QR code and the rest by itself, for gateways that run a browser
- [ ] The routes most apps use of OpenWA, Evolution API, WAHA and WuzAPI, with their webhook payloads
- [ ] Run beside the old gateway for a week, with a report of the differences
- [ ] "Is my app supported?", from an access log or live requests
- [x] `wigwag move` stops and says so when the old gateway is newer than what we tested, or a key cannot be read
- [x] Folders of old GOWA versions: the 32 different storages since 3.9.0, each kept as a test
- [x] A watch on new GOWA releases: each one is started, filled with test keys and moved here
- [x] Export of everything to one file, at any time

## Building faster

- [x] Test mode with numbers that deliver, read, stay silent, are restricted or do not exist
- [x] The story of a message: each step, its time, the next thing to do
- [x] Send all events again since a moment
- [x] A public playground: every visitor of a `--demo` server gets an own device and key for an hour
- [ ] A page your customer opens to link their own number, without an account on your server
- [ ] Events to NATS, Kafka, RabbitMQ and SQS
- [x] Every request in the dashboard as curl, TypeScript, Python, PHP and Go

## Keeping a business running

- [x] Number health in words, with the facts behind it
- [x] A test message to yourself on a timer, so a session that looks connected and is dead is found and started again
- [ ] One person, one chat: phone number and hidden id merged in history, mentions and events
- [ ] Usernames in place of phone numbers
- [ ] Old media of a chat fetched and kept before WhatsApp deletes it
- [ ] Important messages through the official Cloud API while a number is restricted
- [x] One encrypted backup file, restored elsewhere without a QR code
- [x] Files in a bucket on S3, with a copy on the disk for a day
- [x] A live copy of messages, chats and contacts in PostgreSQL
- [x] Nodes for n8n, one for every operation and one that starts a workflow
- [ ] An update that goes back by itself when the new version is not healthy
- [ ] A second server that takes over
- [x] Rules for how long messages, events and files stay
- [x] A path in front of every address, for a server behind a shared proxy
- [ ] Log of who did what, request limits, metrics

## AI agents that can be trusted

- [x] A person approves what an agent wants to send
- [x] Limits per key: chats, messages a day, hours
- [ ] Events over MCP, small answers
- [ ] Voice notes as text, made on your own server, so agents and search can use them
- [ ] A mark on messages written by another robot, so two of them do not answer each other

## Privacy

- [x] Export or delete everything about one person
- [x] A mode that keeps states and no message text
- [ ] Signed releases with a list of parts

## Very easy to start

- [ ] Login with the company account (OIDC) for API, dashboard and MCP
- [x] Dashboard: link, inbox, send, blast, schedules, webhooks, keys, calls, settings
- [ ] `setup`
- [x] `wigwag doctor` looks at an installation and says what to repair
- [x] Docker image and program files for Linux on Intel, AMD and ARM
- [ ] Program files for Windows and macOS

## Speed

- [ ] Our own journal in place of SQLite for messages, queue and webhooks
- [ ] Trials of HTTP server, allocator, JSON and session store on our workload
- [ ] `bench` and the kill test as commands that anyone can run, for other gateways too
