# GOWA parity

Every operation in GOWA's OpenAPI file (commit 88ccf69, 2026-12-25): 146 in total.
Tick a line only when a test calls it and compares the answer with GOWA's contract.

## health (1)

- [x] `GET /health` Health check

## app (2)

- [x] `GET /app/metrics` Get server health metrics
- [x] `GET /app/info` Get server metadata

## metrics (1)

- [x] `GET /metrics` Prometheus metrics

## devices (20)

- [x] `GET /devices` List registered devices
- [x] `POST /devices` Add a new device
- [x] `GET /devices/{device_id}` Get device info
- [x] `DELETE /devices/{device_id}` Remove a device
- [x] `GET /devices/{device_id}/login` Login a device with QR code
- [x] `POST /devices/{device_id}/login/code` Login a device with pairing code
- [x] `POST /devices/{device_id}/logout` Logout device
- [x] `POST /devices/{device_id}/reconnect` Reconnect device
- [x] `GET /devices/{device_id}/status` Get device connection status
- [x] `GET /devices/{device_id}/passkey` Get pending passkey pairing state
- [x] `POST /devices/{device_id}/passkey/response` Submit the WebAuthn assertion for passkey pairing
- [x] `POST /devices/{device_id}/passkey/confirm` Confirm the passkey pairing code
- [x] `GET /devices/{device_id}/proxy` Get device proxy
- [x] `PUT /devices/{device_id}/proxy` Set device proxy
- [x] `POST /devices/{device_id}/proxy/check` Check device proxy
- [x] `GET /devices/{device_id}/webhook` Get device webhook configuration
- [x] `PATCH /devices/{device_id}/webhook` Set device webhook configuration
- [x] `GET /devices/{device_id}/chatwoot/config` Get a device's Chatwoot config
- [x] `PUT /devices/{device_id}/chatwoot/config` Create or update a device's Chatwoot config
- [x] `DELETE /devices/{device_id}/chatwoot/config` Delete a device's Chatwoot config

## user (19)

- [x] `POST /user/presence/subscribe` Subscribe to contact presence
- [x] `GET /user/info` User Info
- [x] `GET /user/avatar` User Avatar
- [x] `POST /user/avatar` User Change Avatar
- [x] `DELETE /user/avatar` Remove profile photo
- [x] `POST /user/about` Update profile About
- [x] `POST /user/pushname` User Change Push Name
- [x] `GET /user/my/privacy` User My Privacy Setting
- [x] `POST /user/my/privacy` Change a privacy setting
- [x] `GET /user/my/groups` List joined groups
- [x] `GET /user/my/newsletters` List followed newsletters
- [x] `GET /user/my/contacts` List contacts
- [x] `GET /user/my/contacts/detailed` Get list of user contacts with every contact name separate
- [x] `GET /user/my/blocklist` Get the account's block list
- [x] `POST /user/block` Block a user
- [x] `POST /user/unblock` Unblock a user
- [x] `GET /user/check` Check if user is on WhatsApp
- [x] `GET /user/lid` Look up a contact's LID and phone number
- [x] `GET /user/business-profile` Get Business Profile Information

## send (26)

- [x] `POST /send/message` Send Message
- [x] `POST /send/image` Send Image
- [x] `POST /send/audio` Send Audio
- [x] `POST /send/file` Send File
- [x] `POST /send/sticker` Send Sticker
- [x] `POST /send/video` Send Video
- [x] `POST /send/contact` Send Contact
- [x] `POST /send/link` Send Link
- [x] `POST /send/location` Send Location
- [x] `POST /send/poll` Create a poll
- [x] `POST /send/presence` Send presence status
- [x] `POST /send/chat-presence` Send chat presence (typing indicator)
- [x] `GET /send/schedules` List scheduled sends
- [x] `GET /send/schedules/{schedule_id}` Get a scheduled send
- [x] `POST /send/schedules/{schedule_id}/pause` Pause a scheduled send
- [x] `POST /send/schedules/{schedule_id}/resume` Resume a paused scheduled send
- [x] `POST /send/schedules/{schedule_id}/cancel` Cancel a scheduled send
- [x] `POST /send/blasts/preview` Preview a Blast
- [x] `POST /send/blasts` Create a Blast
- [x] `GET /send/blasts` List Blasts
- [x] `GET /send/blasts/{id}` Get a Blast
- [x] `GET /send/blasts/{id}/recipients` List Blast recipients
- [x] `POST /send/blasts/{id}/pause` Pause a Blast
- [x] `POST /send/blasts/{id}/resume` Resume a Blast
- [x] `POST /send/blasts/{id}/cancel` Cancel a Blast
- [x] `POST /send/interactive` Send an experimental interactive message

## message (13)

- [x] `POST /message/{message_id}/revoke` Revoke Message
- [x] `POST /message/{message_id}/delete` Delete Message
- [x] `POST /message/{message_id}/poll-vote` Vote in a poll
- [x] `POST /message/{message_id}/reaction` Send reaction to message
- [x] `POST /message/{message_id}/update` Edit message by message ID before 15 minutes
- [x] `POST /message/{message_id}/read` Mark as read message
- [x] `POST /message/{message_id}/played` Mark an audio message as played
- [x] `POST /message/{message_id}/star` Star message
- [x] `POST /message/{message_id}/unstar` Unstar message
- [x] `POST /message/{message_id}/pin` Pin message
- [x] `POST /message/{message_id}/unpin` Unpin message
- [x] `POST /message/{message_id}/forward` Forward Message
- [x] `GET /message/{message_id}/download` Download media from message

## call (10)

- [x] `POST /call/start` Start a 1:1 voice call (beta)
- [x] `POST /call/answer` Answer a ringing 1:1 voice call (beta)
- [x] `POST /call/hangup` End an answered call or cancel an outgoing call (beta)
- [x] `GET /call/status` Inspect the current or last ended voice call (beta)
- [x] `POST /call/media` Play audio or control recording on an opted-in call (beta)
- [x] `GET /call/recording` Download the completed recording as stereo WAV (beta)
- [x] `GET /call/audio` Upgrade to a bidirectional voice WebSocket (beta)
- [x] `GET /call/video` Upgrade to a bidirectional video WebSocket (experimental)
- [x] `POST /call/reject` Reject an incoming call
- [x] `GET /call/logs` Get list of call logs

## chats (1)

- [x] `GET /chats` Get list of chats

## chat (9)

- [x] `GET /chat/{chat_jid}/messages` Get messages from a specific chat
- [x] `POST /chat/{chat_jid}/history` Request older chat history from the phone
- [x] `POST /chat/{chat_jid}/pin` Pin or unpin a chat
- [x] `POST /chat/{chat_jid}/disappearing` Set disappearing messages timer
- [x] `POST /chat/{chat_jid}/archive` Archive or unarchive a chat
- [x] `POST /chat/{chat_jid}/delete` Delete a chat
- [x] `POST /chat/{chat_jid}/read` Mark a chat as read or unread
- [x] `POST /chat/{chat_jid}/label` Add or remove a label on a chat
- [x] `POST /chat/{chat_jid}/mute` Mute or unmute a chat

## labels (4)

- [x] `GET /labels` List labels
- [x] `POST /labels` Create a label
- [x] `PATCH /labels/{label_id}` Rename or recolor a label
- [x] `DELETE /labels/{label_id}` Delete a label

## group (22)

- [x] `GET /group/info` Group Info
- [x] `POST /group` Create group and add participant
- [x] `GET /group/participants` List group participants
- [x] `POST /group/participants` Adding more participants to group
- [x] `GET /group/participants/export` Export all group participants as CSV
- [x] `POST /group/participants/remove` Remove participants from group
- [x] `POST /group/participants/promote` Promote participants to admin
- [x] `POST /group/participants/demote` Demote participants to member
- [x] `POST /group/join-with-link` Join group with link
- [x] `GET /group/info-from-link` Get group information from invitation link
- [x] `GET /group/participant-requests` List pending requests to join a group
- [x] `POST /group/participant-requests/approve` Approve participant request to join group
- [x] `POST /group/participant-requests/reject` Reject participant request to join group
- [x] `POST /group/leave` Leave group
- [x] `POST /group/photo` Set group photo
- [x] `POST /group/name` Set group name
- [x] `POST /group/locked` Set group locked status
- [x] `POST /group/member-add-mode` Set group member add mode
- [x] `POST /group/join-approval` Set group join approval
- [x] `POST /group/announce` Set group announce mode
- [x] `POST /group/topic` Set group topic
- [x] `GET /group/invite-link` Group Invite Link

## newsletter (13)

- [x] `POST /newsletter/follow` Follow newsletter
- [x] `POST /newsletter/unfollow` Unfollow newsletter
- [x] `POST /newsletter/create` Create newsletter
- [x] `POST /newsletter/mute` Mute newsletter
- [x] `POST /newsletter/unmute` Unmute newsletter
- [x] `GET /newsletter/info` Get newsletter (channel) metadata
- [x] `GET /newsletter/directory` Browse or search the public channel directory
- [x] `GET /newsletter/messages` Get latest newsletter (channel) messages
- [x] `GET /newsletter/message-updates` Get newsletter message counters
- [x] `GET /newsletter/live-updates` List newsletter live-update subscriptions
- [x] `POST /newsletter/live-updates` Subscribe to newsletter live updates
- [x] `DELETE /newsletter/live-updates` Stop renewing newsletter live updates
- [x] `GET /newsletter/messages/{server_id}/download` Download media from a newsletter message

## chatwoot (5)

- [x] `POST /chatwoot/sync` Sync message history to Chatwoot
- [x] `GET /chatwoot/sync/status` Get Chatwoot sync progress
- [x] `POST /chatwoot/webhook` Chatwoot webhook endpoint
- [x] `POST /chatwoot/webhook/{device_id}` Per-device Chatwoot webhook endpoint
- [x] `GET /chatwoot/configs` List per-device Chatwoot configs

## Webhooks

`tests/it/payloads.rs` sends every event through the gateway and compares the payload with the fields in GOWA's
`docs/webhook-payload.md`. A payload has GOWA's fields and our own `type` and `content` next to them.

What differs from GOWA:

| GOWA | Here | Why |
| --- | --- | --- |
| A poll vote arrives as `message` with `poll.type: "vote"` | `message.poll_vote`, with the same `body` and `poll` | A bot would read the vote as a text and answer it |
| Media has a `path` or a `url`, depending on a setting | Always a `path` | The file is downloaded when you open the path, so the webhook does not wait for it. The path needs your API key |
| `template` | `buttons`, with the same buttons | One name for one thing |
| `device.qr` | Not in webhooks. `GET /devices/{device_id}/login` gives the code | Whoever has the code can link a device |
| `newsletter.joined`, `newsletter.left`, `newsletter.mute` | Not sent yet | The WhatsApp library does not report them |
| `raw` | Not sent | `content` has what the message says |

Not compared in the simulation: `label.edit` and `group.info`. They are built from WhatsApp's own events.
