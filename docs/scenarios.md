# Who uses Wigwag, and for what

Each scenario names the person, what they do, and which parts of Wigwag it needs. A scenario is done when a test walks
through it from the first step to the last. Open parts are in [roadmap.md](roadmap.md).

## People who never see the API

| Who | What they want | How it goes | Needs |
| --- | --- | --- | --- |
| Shop owner with one phone | Orders and questions answered by two employees | Scans one QR code, both employees read and answer in the browser | dashboard, inbox, assignment |
| Church or school office | A reminder for people who asked for it, every week | Uploads a list, writes one message, sees who got it and who left the list | blast, schedule, opt-out |
| Clinic | Appointment reminders, with an answer that counts | Sends a message with two buttons, sees who confirmed | schedule, poll or buttons, answers |
| Somebody whose number was restricted | To know what happened and what to do | Reads one page: what WhatsApp limits, until when, what still works | number health |
| Family helper with a Windows PC | To try it tonight | Downloads one file, starts it, scans a code | program files, setup, first start in the browser |

## People who build with it

| Who | What they want | How it goes | Needs |
| --- | --- | --- | --- |
| Developer of a web shop | One-time codes and order updates | Builds against test numbers, then links a real one without changing code | test mode, SDK, delivery states |
| Team that runs another gateway today | To move without risk | `wigwag move --dry-run`, then `wigwag move`. Same address, login and device names | move, GOWA routes |
| Team on another gateway | The same, from OpenWA, Evolution API, WAHA or WuzAPI | The same command. A QR code only where the old gateway keeps no keys | more readers, more routes |
| Person who debugs at night | Why a message did not arrive | Opens the message, reads each step with its time and the next thing to do | message story |
| Developer whose server was down | The events that were missed | Asks for everything since nine o'clock again | replay |
| Agency with forty customers | Each customer sees only their number | One key per customer, a log of who did what | scoped keys, audit log |
| Somebody with an AI agent | The agent writes, a person decides | The agent drafts over MCP, a person approves on the phone | drafts, limits per key |

## When things go wrong

| What happens | What people should notice | Proof |
| --- | --- | --- |
| Power cut while sending | Nothing. Each message arrives once | kill test |
| WhatsApp changes its version | Nothing. The gateway takes the new one by itself | `check`, every three hours |
| WhatsApp restricts the number | New chats stop, replies go on, important ones go through the official API if the owner chose that | restriction test, Cloud API |
| The receiver of webhooks is down | Events wait on disk and arrive in order | outbox test |
| The disk fills up | Old files go by a rule, new messages still arrive | retention |
| An update goes wrong | The version before starts again with the same data | update test |
| The server is lost | One encrypted backup file brings back every number without a QR code | backup and restore |
| Two gateways answer each other | The loop stops after one answer each | loop test |
| A person asks for their data, or to be forgotten | One request exports or deletes everything about them | export and delete |

