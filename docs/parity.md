# GOWA parity

Every operation in GOWA's OpenAPI file (commit 88ccf69, 2026-12-25): 146 in total.
Tick a line only when a test calls it and compares the answer with GOWA's contract.

## health (1)

- [ ] `GET /health` Health check

## app (2)

- [ ] `GET /app/metrics` Get server health metrics
- [ ] `GET /app/info` Get server metadata

## metrics (1)

- [ ] `GET /metrics` Prometheus metrics

## devices (20)

- [ ] `GET /devices` List registered devices
- [ ] `POST /devices` Add a new device
- [ ] `GET /devices/{device_id}` Get device info
- [ ] `DELETE /devices/{device_id}` Remove a device
- [ ] `GET /devices/{device_id}/login` Login a device with QR code
- [ ] `POST /devices/{device_id}/login/code` Login a device with pairing code
- [ ] `POST /devices/{device_id}/logout` Logout device
- [ ] `POST /devices/{device_id}/reconnect` Reconnect device
- [ ] `GET /devices/{device_id}/status` Get device connection status
- [ ] `GET /devices/{device_id}/passkey` Get pending passkey pairing state
- [ ] `POST /devices/{device_id}/passkey/response` Submit the WebAuthn assertion for passkey pairing
- [ ] `POST /devices/{device_id}/passkey/confirm` Confirm the passkey pairing code
- [ ] `GET /devices/{device_id}/proxy` Get device proxy
- [ ] `PUT /devices/{device_id}/proxy` Set device proxy
- [ ] `POST /devices/{device_id}/proxy/check` Check device proxy
- [ ] `GET /devices/{device_id}/webhook` Get device webhook configuration
- [ ] `PATCH /devices/{device_id}/webhook` Set device webhook configuration
- [ ] `GET /devices/{device_id}/chatwoot/config` Get a device's Chatwoot config
- [ ] `PUT /devices/{device_id}/chatwoot/config` Create or update a device's Chatwoot config
- [ ] `DELETE /devices/{device_id}/chatwoot/config` Delete a device's Chatwoot config

## user (19)

- [ ] `POST /user/presence/subscribe` Subscribe to contact presence
- [ ] `GET /user/info` User Info
- [ ] `GET /user/avatar` User Avatar
- [ ] `POST /user/avatar` User Change Avatar
- [ ] `DELETE /user/avatar` Remove profile photo
- [ ] `POST /user/about` Update profile About
- [ ] `POST /user/pushname` User Change Push Name
- [ ] `GET /user/my/privacy` User My Privacy Setting
- [ ] `POST /user/my/privacy` Change a privacy setting
- [ ] `GET /user/my/groups` List joined groups
- [ ] `GET /user/my/newsletters` List followed newsletters
- [ ] `GET /user/my/contacts` List contacts
- [ ] `GET /user/my/contacts/detailed` Get list of user contacts with every contact name separate
- [ ] `GET /user/my/blocklist` Get the account's block list
- [ ] `POST /user/block` Block a user
- [ ] `POST /user/unblock` Unblock a user
- [ ] `GET /user/check` Check if user is on WhatsApp
- [ ] `GET /user/lid` Look up a contact's LID and phone number
- [ ] `GET /user/business-profile` Get Business Profile Information

## send (26)

- [ ] `POST /send/message` Send Message
- [ ] `POST /send/image` Send Image
- [ ] `POST /send/audio` Send Audio
- [ ] `POST /send/file` Send File
- [ ] `POST /send/sticker` Send Sticker
- [ ] `POST /send/video` Send Video
- [ ] `POST /send/contact` Send Contact
- [ ] `POST /send/link` Send Link
- [ ] `POST /send/location` Send Location
- [ ] `POST /send/poll` Create a poll
- [ ] `POST /send/presence` Send presence status
- [ ] `POST /send/chat-presence` Send chat presence (typing indicator)
- [ ] `GET /send/schedules` List scheduled sends
- [ ] `GET /send/schedules/{schedule_id}` Get a scheduled send
- [ ] `POST /send/schedules/{schedule_id}/pause` Pause a scheduled send
- [ ] `POST /send/schedules/{schedule_id}/resume` Resume a paused scheduled send
- [ ] `POST /send/schedules/{schedule_id}/cancel` Cancel a scheduled send
- [ ] `POST /send/blasts/preview` Preview a Blast
- [ ] `POST /send/blasts` Create a Blast
- [ ] `GET /send/blasts` List Blasts
- [ ] `GET /send/blasts/{id}` Get a Blast
- [ ] `GET /send/blasts/{id}/recipients` List Blast recipients
- [ ] `POST /send/blasts/{id}/pause` Pause a Blast
- [ ] `POST /send/blasts/{id}/resume` Resume a Blast
- [ ] `POST /send/blasts/{id}/cancel` Cancel a Blast
- [ ] `POST /send/interactive` Send an experimental interactive message

## message (13)

- [ ] `POST /message/{message_id}/revoke` Revoke Message
- [ ] `POST /message/{message_id}/delete` Delete Message
- [ ] `POST /message/{message_id}/poll-vote` Vote in a poll
- [ ] `POST /message/{message_id}/reaction` Send reaction to message
- [ ] `POST /message/{message_id}/update` Edit message by message ID before 15 minutes
- [ ] `POST /message/{message_id}/read` Mark as read message
- [ ] `POST /message/{message_id}/played` Mark an audio message as played
- [ ] `POST /message/{message_id}/star` Star message
- [ ] `POST /message/{message_id}/unstar` Unstar message
- [ ] `POST /message/{message_id}/pin` Pin message
- [ ] `POST /message/{message_id}/unpin` Unpin message
- [ ] `POST /message/{message_id}/forward` Forward Message
- [ ] `GET /message/{message_id}/download` Download media from message

## call (10)

- [ ] `POST /call/start` Start a 1:1 voice call (beta)
- [ ] `POST /call/answer` Answer a ringing 1:1 voice call (beta)
- [ ] `POST /call/hangup` End an answered call or cancel an outgoing call (beta)
- [ ] `GET /call/status` Inspect the current or last ended voice call (beta)
- [ ] `POST /call/media` Play audio or control recording on an opted-in call (beta)
- [ ] `GET /call/recording` Download the completed recording as stereo WAV (beta)
- [ ] `GET /call/audio` Upgrade to a bidirectional voice WebSocket (beta)
- [ ] `GET /call/video` Upgrade to a bidirectional video WebSocket (experimental)
- [ ] `POST /call/reject` Reject an incoming call
- [ ] `GET /call/logs` Get list of call logs

## chats (1)

- [ ] `GET /chats` Get list of chats

## chat (9)

- [ ] `GET /chat/{chat_jid}/messages` Get messages from a specific chat
- [ ] `POST /chat/{chat_jid}/history` Request older chat history from the phone
- [ ] `POST /chat/{chat_jid}/pin` Pin or unpin a chat
- [ ] `POST /chat/{chat_jid}/disappearing` Set disappearing messages timer
- [ ] `POST /chat/{chat_jid}/archive` Archive or unarchive a chat
- [ ] `POST /chat/{chat_jid}/delete` Delete a chat
- [ ] `POST /chat/{chat_jid}/read` Mark a chat as read or unread
- [ ] `POST /chat/{chat_jid}/label` Add or remove a label on a chat
- [ ] `POST /chat/{chat_jid}/mute` Mute or unmute a chat

## labels (4)

- [ ] `GET /labels` List labels
- [ ] `POST /labels` Create a label
- [ ] `PATCH /labels/{label_id}` Rename or recolor a label
- [ ] `DELETE /labels/{label_id}` Delete a label

## group (22)

- [ ] `GET /group/info` Group Info
- [ ] `POST /group` Create group and add participant
- [ ] `GET /group/participants` List group participants
- [ ] `POST /group/participants` Adding more participants to group
- [ ] `GET /group/participants/export` Export all group participants as CSV
- [ ] `POST /group/participants/remove` Remove participants from group
- [ ] `POST /group/participants/promote` Promote participants to admin
- [ ] `POST /group/participants/demote` Demote participants to member
- [ ] `POST /group/join-with-link` Join group with link
- [ ] `GET /group/info-from-link` Get group information from invitation link
- [ ] `GET /group/participant-requests` List pending requests to join a group
- [ ] `POST /group/participant-requests/approve` Approve participant request to join group
- [ ] `POST /group/participant-requests/reject` Reject participant request to join group
- [ ] `POST /group/leave` Leave group
- [ ] `POST /group/photo` Set group photo
- [ ] `POST /group/name` Set group name
- [ ] `POST /group/locked` Set group locked status
- [ ] `POST /group/member-add-mode` Set group member add mode
- [ ] `POST /group/join-approval` Set group join approval
- [ ] `POST /group/announce` Set group announce mode
- [ ] `POST /group/topic` Set group topic
- [ ] `GET /group/invite-link` Group Invite Link

## newsletter (13)

- [ ] `POST /newsletter/follow` Follow newsletter
- [ ] `POST /newsletter/unfollow` Unfollow newsletter
- [ ] `POST /newsletter/create` Create newsletter
- [ ] `POST /newsletter/mute` Mute newsletter
- [ ] `POST /newsletter/unmute` Unmute newsletter
- [ ] `GET /newsletter/info` Get newsletter (channel) metadata
- [ ] `GET /newsletter/directory` Browse or search the public channel directory
- [ ] `GET /newsletter/messages` Get latest newsletter (channel) messages
- [ ] `GET /newsletter/message-updates` Get newsletter message counters
- [ ] `GET /newsletter/live-updates` List newsletter live-update subscriptions
- [ ] `POST /newsletter/live-updates` Subscribe to newsletter live updates
- [ ] `DELETE /newsletter/live-updates` Stop renewing newsletter live updates
- [ ] `GET /newsletter/messages/{server_id}/download` Download media from a newsletter message

## chatwoot (5)

- [ ] `POST /chatwoot/sync` Sync message history to Chatwoot
- [ ] `GET /chatwoot/sync/status` Get Chatwoot sync progress
- [ ] `POST /chatwoot/webhook` Chatwoot webhook endpoint
- [ ] `POST /chatwoot/webhook/{device_id}` Per-device Chatwoot webhook endpoint
- [ ] `GET /chatwoot/configs` List per-device Chatwoot configs
