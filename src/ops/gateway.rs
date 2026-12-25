//! Operations of the gateway itself: devices, messages, files and API keys.

use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::types::{Address, Key as MessageKey, Media, Sent};
use super::whatsapp::{DeleteForMe, Edit, MarkRead, PinMessage, React, Revoke, Star};
use super::{Context, DONE, Done, Nothing, Op, Scope, Verb, op};
use crate::access::{Key, NewKey};
use crate::core::{ApiError, Device, Login, Message, NewDevice, NewMessage, now};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateDevice {
    /// Your own name for it, such as `shop`. One is made up when you leave it out.
    id: Option<String>,
    webhook_url: Option<String>,
    webhook_secret: Option<String>,
    /// Comma separated event names. All events when left out.
    webhook_events: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Scan {
    /// True when the number is linked and there is nothing to scan.
    linked: bool,
    /// The text to draw as a QR code.
    code: Option<String>,
    /// A picture of the code that needs no API key, until the code expires.
    picture: Option<String>,
    expires_at: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Phone {
    /// The number to link, with country code.
    phone: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct PairCode {
    /// Type it on the phone under Linked devices, Link with phone number.
    code: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendText {
    to: Address,
    text: String,
    /// The id of the message this one answers.
    reply_to: Option<String>,
    /// Wait up to this many seconds for WhatsApp's answer. Without it the reply comes as soon as the message is safe on disk.
    #[serde(default)]
    wait_seconds: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListMessages {
    chat: Option<Address>,
    /// Continue from `next_before` of the page you have.
    before: Option<i64>,
    /// 1 to 200, 50 when left out.
    limit: Option<i64>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Messages {
    messages: Vec<Message>,
    next_before: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OneMessage {
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditMessage {
    id: String,
    text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReactToMessage {
    id: String,
    emoji: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PinThis {
    id: String,
    /// 86400, 604800 or 2592000. One week when left out.
    seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteHere {
    id: String,
    #[serde(default)]
    keep_media: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Upload {
    file: Media,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Stored {
    /// Use it as `{"id": ...}` wherever an operation takes a file.
    id: String,
    mime: String,
    size: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateKey {
    name: String,
    /// What the key may do. Give each key only what it needs.
    permissions: Vec<Scope>,
    /// The only devices this key may use. All devices when left out.
    #[serde(default)]
    devices: Vec<String>,
    /// Unix time in seconds. The key never expires when left out.
    expires_at: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct KeyId {
    id: String,
}

/// The device's own view of a stored message, as WhatsApp needs it to act on it.
async fn target(cx: &Context, id: &str) -> Result<(MessageKey, Message), ApiError> {
    let m = cx.core.message(&cx.device, id).await?;
    let key = MessageKey { chat: m.chat.clone(), id: m.id.clone(), sender: m.sender.clone(), from_me: m.from_me };
    Ok((key, m))
}

async fn mark(cx: Context, id: String, played: bool) -> Result<Done, ApiError> {
    let (key, _) = target(&cx, &id).await?;
    if key.from_me {
        return Err(ApiError::new(
            400,
            "OWN_MESSAGE",
            "This number sent the message itself, so there is nothing to mark.",
        ));
    }
    let sender = key.sender.filter(|_| key.chat.ends_with("@g.us"));
    cx.core.act(&cx.device, MarkRead { chat: key.chat, sender, ids: vec![key.id], played }).await
}

async fn own(cx: &Context, id: &str) -> Result<MessageKey, ApiError> {
    let (key, _) = target(cx, id).await?;
    if key.from_me {
        Ok(key)
    } else {
        Err(ApiError::new(403, "NOT_YOUR_MESSAGE", "Only messages sent by this number can be edited."))
    }
}

fn devices() -> Vec<Op> {
    use Scope::{Read, Session};
    use Verb::{Delete, Get, Post};
    vec![
        op(
            "devices.list",
            Get,
            "/devices",
            Read,
            "List the devices and how each one is doing.",
            |cx, _: Nothing| async move {
                let all = cx.core.devices().await?;
                Ok(all.into_iter().filter(|d| cx.caller.may_use(&d.id).is_ok()).collect::<Vec<Device>>())
            },
        ),
        op(
            "devices.create",
            Post,
            "/devices",
            Session,
            "Add a device. Link a number to it with the QR code or a pairing code.",
            |cx, i: CreateDevice| async move {
                let CreateDevice { id, webhook_url, webhook_secret, webhook_events } = i;
                if let Some(id) = &id {
                    cx.caller.may_use(id)?;
                }
                cx.core.add_device(NewDevice { id, webhook_url, webhook_secret, webhook_events }).await
            },
        )
        .status(201),
        op("devices.get", Get, "/devices/{device}", Read, "Read one device.", |cx, _: Nothing| async move {
            cx.core.device(&cx.device).await
        }),
        op(
            "devices.delete",
            Delete,
            "/devices/{device}",
            Session,
            "Log a device out and delete it with its messages.",
            |cx, _: Nothing| async move { cx.core.remove_device(&cx.device).await.map(|()| DONE) },
        ),
        op(
            "devices.qr",
            Get,
            "/devices/{device}/qr",
            Session,
            "Get the QR code that links a number to this device.",
            |cx, _: Nothing| async move {
                Ok(match cx.core.login(&cx.device).await? {
                    Login::AlreadyLinked => Scan { linked: true, code: None, picture: None, expires_at: None },
                    Login::Scan(qr) => Scan {
                        linked: false,
                        code: Some(qr.code),
                        picture: Some(format!("/statics/qrcode/{}.png", qr.token)),
                        expires_at: Some(qr.expires_at),
                    },
                })
            },
        ),
        op(
            "devices.pair_code",
            Post,
            "/devices/{device}/pair-code",
            Session,
            "Get a code to type on the phone instead of scanning.",
            |cx, i: Phone| async move { cx.core.pair_code(&cx.device, &i.phone).await.map(|code| PairCode { code }) },
        ),
        op(
            "devices.logout",
            Post,
            "/devices/{device}/logout",
            Session,
            "Unlink the number and keep the device.",
            |cx, _: Nothing| async move { cx.core.logout(&cx.device).await.map(|()| DONE) },
        ),
    ]
}

fn messages() -> Vec<Op> {
    use Scope::{Delete as Remove, Manage, Read, Send};
    use Verb::{Delete, Get, Post, Put};
    vec![
        op(
            "messages.send_text",
            Post,
            "/devices/{device}/messages/text",
            Send,
            "Send a text message to a person, group or channel.",
            |cx, i: SendText| async move {
                let new = NewMessage {
                    device: cx.device.clone(),
                    chat: i.to.0,
                    text: i.text,
                    reply_to: i.reply_to,
                    idempotency_key: cx.idempotency_key,
                };
                let sent = cx.core.send(new).await?;
                if i.wait_seconds == 0 {
                    return Ok(sent);
                }
                cx.core.settle(&cx.device, &sent.id, Duration::from_secs(i.wait_seconds.min(60))).await
            },
        )
        .status(202),
        op(
            "messages.list",
            Get,
            "/devices/{device}/messages",
            Read,
            "List messages, newest first, of one chat or of all.",
            |cx, i: ListMessages| async move {
                let limit = i.limit.unwrap_or(50);
                let (messages, next_before) =
                    cx.core.messages(&cx.device, i.chat.map(|c| c.0), i.before, limit).await?;
                Ok(Messages { messages, next_before })
            },
        ),
        op(
            "messages.get",
            Get,
            "/devices/{device}/messages/{id}",
            Read,
            "Read one message and how far it got.",
            |cx, i: OneMessage| async move { cx.core.message(&cx.device, &i.id).await },
        ),
        op(
            "messages.edit",
            Put,
            "/devices/{device}/messages/{id}",
            Send,
            "Change the text of a sent message. WhatsApp allows this for 15 minutes.",
            |cx, i: EditMessage| async move {
                let key = own(&cx, &i.id).await?;
                cx.core.act(&cx.device, Edit { key, text: i.text }).await
            },
        ),
        op(
            "messages.revoke",
            Delete,
            "/devices/{device}/messages/{id}",
            Remove,
            "Delete a message for everyone. Group admins can delete messages of others.",
            |cx, i: OneMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, Revoke { key }).await
            },
        ),
        op(
            "messages.delete_for_me",
            Post,
            "/devices/{device}/messages/{id}/delete-for-me",
            Remove,
            "Delete a message on the devices of this number only.",
            |cx, i: DeleteHere| async move {
                let (key, m) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, DeleteForMe { key, sent_at: m.created_at, keep_media: i.keep_media }).await
            },
        ),
        op(
            "messages.react",
            Put,
            "/devices/{device}/messages/{id}/reaction",
            Send,
            "React to a message with an emoji.",
            |cx, i: ReactToMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, React { key, emoji: i.emoji }).await
            },
        ),
        op(
            "messages.unreact",
            Delete,
            "/devices/{device}/messages/{id}/reaction",
            Send,
            "Take a reaction back.",
            |cx, i: OneMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, React { key, emoji: String::new() }).await
            },
        ),
        op(
            "messages.star",
            Post,
            "/devices/{device}/messages/{id}/star",
            Manage,
            "Star a message.",
            |cx, i: OneMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, Star { key, on: true }).await
            },
        ),
        op(
            "messages.unstar",
            Delete,
            "/devices/{device}/messages/{id}/star",
            Manage,
            "Remove the star from a message.",
            |cx, i: OneMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, Star { key, on: false }).await
            },
        ),
        op(
            "messages.pin",
            Post,
            "/devices/{device}/messages/{id}/pin",
            Send,
            "Pin a message in its chat for everyone.",
            |cx, i: PinThis| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, PinMessage { key, seconds: Some(i.seconds.unwrap_or(604_800)) }).await
            },
        ),
        op(
            "messages.unpin",
            Delete,
            "/devices/{device}/messages/{id}/pin",
            Send,
            "Unpin a message.",
            |cx, i: OneMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, PinMessage { key, seconds: None }).await as Result<Sent, _>
            },
        ),
        op(
            "messages.read",
            Post,
            "/devices/{device}/messages/{id}/read",
            Send,
            "Send the read receipt of a received message.",
            |cx, i: OneMessage| mark(cx, i.id, false),
        ),
        op(
            "messages.played",
            Post,
            "/devices/{device}/messages/{id}/played",
            Send,
            "Tell the sender that a voice note was played.",
            |cx, i: OneMessage| mark(cx, i.id, true),
        ),
    ]
}

fn files_and_keys() -> Vec<Op> {
    use Scope::{Admin, Send};
    use Verb::{Delete, Get, Post};
    vec![
        op(
            "media.upload",
            Post,
            "/media",
            Send,
            "Store a file once and use its id in later requests.",
            |cx, mut i: Upload| async move {
                cx.core.media.fill(&mut i.file).await?;
                let path = i.file.file.unwrap_or_default();
                let size = tokio::fs::metadata(path).await.map_err(anyhow::Error::from)?.len();
                Ok(Stored { id: i.file.id.unwrap_or_default(), mime: i.file.mime.unwrap_or_default(), size })
            },
        )
        .status(201),
        op(
            "keys.list",
            Get,
            "/keys",
            Admin,
            "List the API keys. Their secrets are not stored.",
            |cx, _: Nothing| async move { cx.core.access.list(&cx.core.store).await },
        ),
        op(
            "keys.create",
            Post,
            "/keys",
            Admin,
            "Create an API key with its own permissions and devices.",
            |cx, i: CreateKey| async move {
                if i.permissions.is_empty() {
                    return Err(ApiError::new(
                        400,
                        "VALIDATION_ERROR",
                        "permissions: give the key at least one permission.",
                    ));
                }
                for scope in &i.permissions {
                    cx.caller.may(*scope)?;
                }
                if i.devices.is_empty() && !cx.caller.devices.is_empty() {
                    let text = "devices: your own key is limited to some devices, so name the devices of the new key.";
                    return Err(ApiError::new(403, "DEVICE_NOT_ALLOWED", text));
                }
                for device in &i.devices {
                    cx.caller.may_use(device)?;
                }
                let id = format!("key_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                let CreateKey { name, permissions, devices, expires_at } = i;
                let key = Key { id, name, permissions, devices, created_at: now(), expires_at };
                cx.core.access.create(&cx.core.store, key).await as Result<NewKey, _>
            },
        )
        .status(201),
        op(
            "keys.revoke",
            Delete,
            "/keys/{id}",
            Admin,
            "Revoke an API key. It stops working at once.",
            |cx, i: KeyId| async move { cx.core.access.revoke(&cx.core.store, i.id).await.map(|()| DONE) },
        ),
    ]
}

pub fn ops() -> Vec<Op> {
    [devices(), messages(), files_and_keys()].into_iter().flatten().collect()
}
