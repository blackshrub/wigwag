# Kabar

Kabar is a WhatsApp API gateway you run on your own server. Your app sends a message with one HTTP request, and Kabar
tells it what really happened to that message.

## Who it is for

Developers and small teams who already send WhatsApp messages from their own software: order updates, reminders,
one-time codes, replies from a support desk. Many of them run go-whatsapp-web-multidevice (GOWA) today.

It also serves the person who never sees the API, such as a shop admin or an office volunteer. They link the number, read
chats, and see in plain words when WhatsApp has restricted it.

## What we aim to be

The fastest, most reliable and most complete WhatsApp gateway. We say each of these in public only once it is shown:

| Aim | Shown by |
| --- | --- |
| Fastest | A benchmark script anyone can run against GOWA and other gateways on one machine |
| Most reliable | Tests that kill the process mid-send and find no lost and no double message |
| Secure | A published threat list, each entry with a test |
| Most complete | `docs/parity.md` fully ticked, then the features GOWA lacks |
| Friendly | People from both audiences finish the main task without help |

## Main job

Send a message through a linked number and know its true state: queued, sending, accepted by WhatsApp, delivered, read,
or failed with the reason.

## Rules the product keeps

1. A request that works on GOWA works here: same paths, same fields, same webhook payloads. Differences are listed in
   the docs.
2. Kabar never reports a message as sent before WhatsApp has accepted it.
3. A message or webhook that was accepted survives a restart. A retry never sends it twice.
4. When WhatsApp restricts a number, Kabar stops new chats from that number and shows until when.
5. When WhatsApp changes, Kabar notices before its users do, and an update never makes them link their number again.
6. Speed claims come with the script that measured them.

## Out of scope

- Promises that a number cannot be banned. WhatsApp decides that, and unofficial clients break its terms.
- Tools for hiding automation: fake device fingerprints, rotating proxies, random text variations.
- Bulk messages to people who did not ask for them.

## Two engines

| Engine | Use it for | Risk |
| --- | --- | --- |
| Linked device | Replies, groups, low volume on an existing number | WhatsApp may restrict or ban the number |
| Official Cloud API (planned) | High volume and anything the business depends on | Meta's rules, templates and prices apply |

Both sit behind the same API, so moving a number to the official one does not mean rewriting the app.

## Terms

| English | Indonesian | Meaning |
| --- | --- | --- |
| Device | Perangkat | One linked WhatsApp number |
| Link | Tautkan | Connect a number by QR or code |
| Queued | Antre | Stored by Kabar, not yet handed to WhatsApp |
| Sending | Mengirim | Handed to WhatsApp, no answer yet |
| Accepted | Diterima WhatsApp | WhatsApp's server confirmed it |
| Delivered | Sampai | It reached the recipient's phone |
| Read | Dibaca | The recipient opened it |
| Restricted | Dibatasi | WhatsApp blocks new chats for a while |

## Decisions

- 2026-12-25: Rust with the whatsapp-rust library. Rattle was considered and rejected: its authors call it a research
  preview that is not maintained and should not be deployed.
- 2026-12-25: GOWA's REST contract is the compatibility target, because people can then switch without changing code.
- 2026-12-25: SQLite by default, so the whole gateway is one binary and one folder.
