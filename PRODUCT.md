# Wigwag

Wigwag is a self-hosted WhatsApp gateway written in Rust. Connect your numbers to your app over REST and webhooks, or to an
AI agent over MCP. Your app sends a message with one HTTP request, and Wigwag tells it what really happened to that message.

A wigwag is a message sent by waving a flag.

## Who it is for

Developers and small teams who already send WhatsApp messages from their own software: order updates, reminders,
one-time codes, replies from a support desk. Many of them run another self-hosted gateway today.

It also serves the person who never sees the API, such as a shop admin or an office volunteer. They link the number, read
chats, and see in plain words when WhatsApp has restricted it.

## Our philosophy

We want this to be the fastest, most reliable and most compatible WhatsApp gateway ever made, with the most complete and
flexible API and the best interface. We hold ourselves to it:

1. **We measure, then we choose.** No part gets in because it is the usual choice. Every engine, library and format is
   tested against its best rivals on our own workload, and the numbers are kept in `bench/`.
2. **We build our own engine where ours wins.** If a part we write is faster and at least as safe, we use ours. If it is
   not, we use the better one and keep trying.
3. **Fast never means less safe.** A speed result counts only after the part has passed the power-cut and crash tests.
4. **We compare on everything.** Features, API, reliability, security, speed, memory, setup and interface, against every
   gateway people really use. Where another one is ahead, that is our next task.
5. **We move when WhatsApp moves.** The version and protocol WhatsApp Web serves are checked all day against our build.
6. **We claim only what anyone can repeat.** Each claim comes with the command that proves it, and we publish the results
   we lose too.

| Aim | Shown by |
| --- | --- |
| Fastest | A benchmark script anyone can run against every similar gateway on one machine |
| Most reliable | Tests that kill the process mid-send and cut the power mid-write, with no message lost or sent twice |
| Most compatible | A real connection every three hours with the version WhatsApp Web serves at that moment |
| Most complete | `docs/parity.md` fully ticked, then the features the others lack |
| Secure | A published threat list, each entry with a test |
| Best to use | People from both audiences finish the main task without help |

## Main job

Send a message through a linked number and know its true state: queued, sending, accepted by WhatsApp, delivered, read,
or failed with the reason.

## Rules the product keeps

1. Whoever moves here keeps their numbers and as much of their code as possible. The routes of the gateways people come from
   answer with the same fields, and differences are listed in the docs.
2. Wigwag never reports a message as sent before WhatsApp has accepted it.
3. A message or webhook that was accepted survives a restart. A retry never sends it twice.
4. When WhatsApp restricts a number, Wigwag stops new chats from that number and shows until when.
5. When WhatsApp changes, Wigwag notices before its users do, and an update never makes them link their number again.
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

| Term | Meaning |
| --- | --- |
| Device | One linked WhatsApp number |
| Link | Connect a number by QR or code |
| Queued | Stored by the gateway, not yet handed to WhatsApp |
| Sending | Handed to WhatsApp, no answer yet |
| Accepted | WhatsApp's server confirmed it |
| Delivered | It reached the recipient's phone |
| Read | The recipient opened it |
| Restricted | WhatsApp blocks new chats for a while |

## Decisions

- 2026-12-25: The name is Wigwag. The word WhatsApp stays out of the repository, image and domain names, because it is Meta's.
- 2026-12-25: People get the same program in two forms: a Docker image for Intel, AMD and ARM servers, and files for Linux, Windows
  and macOS. A `setup` command asks only what has no safe default and ends with a linked number. Nobody edits a file by hand.
- 2026-12-25: Every kind of failure that users of the other gateways reported becomes a rule in the design with a test, not a repair afterwards.
- 2026-12-25: Rust with the whatsapp-rust library. Rattle was considered and rejected: its authors call it a research
  preview that is not maintained and should not be deployed.
- 2026-12-25: GOWA's REST contract is the first one we answer, because its users can then switch without changing code. Others follow.
- 2026-12-25: One binary and one folder. Nothing else to install or run.
- 2026-12-25: English everywhere: interface, API, docs, examples and test data.
- 2026-12-25: Our own journal takes over from SQLite for messages, queue and webhooks. It confirmed 27,000 writes a
  second for 64 callers, against 11,000 for the next best of four engines (`bench/storage/README.md`). Until it is
  built in, the store is SQLite.
